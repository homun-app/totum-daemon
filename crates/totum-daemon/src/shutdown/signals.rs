//! Segnali di arresto su macOS e Linux (D15, AD-051).
//!
//! I tre segnali — SIGTERM, SIGINT e SIGHUP — sono bloccati con
//! `pthread_sigmask` all'inizio di `main`, prima di creare qualunque thread:
//! tutti i thread creati dopo ereditano la maschera, nessuno viene interrotto e
//! nessun gestore asincrono esiste. Un thread dedicato li legge con [`sigwait`]
//! ([`watch`]): alla prima consegna attiva l'arresto ordinato con la sorgente
//! corrispondente, alla seconda termina subito il processo con codice 1.
//!
//! `sigset_t` è trattato come un buffer opaco di almeno 128 byte allineato a 8
//! ([`SignalSet`]): più grande del tipo vero su macOS (4 byte) e su Linux con
//! glibc e musl (128 byte), passato sempre per indirizzo, vi si scrive
//! soltanto con `sigemptyset` e `sigaddset` e non se ne legge mai il
//! contenuto. I numeri dei tre segnali sono gli stessi sulle due piattaforme;
//! [`SIG_BLOCK`] e [`SIG_SETMASK`] no — valgono 1 e 3 su macOS, 0 e 2 su
//! Linux, con glibc come con musl, e 1 e 3 di nuovo su Linux MIPS — e sono
//! dichiarati per sistema: con i valori di macOS su Linux [`block`]
//! sbloccerebbe invece di bloccare e [`clear_mask_in_child`] fallirebbe con
//! `EINVAL`. Una prova di libreria confronta le costanti con i valori attesi e,
//! leggendo la maschera del thread con la libreria C, verifica che i tre
//! segnali risultino bloccati dopo [`block`] e non più dopo l'azzeramento: su
//! ogni sistema è la libreria C a dire se le costanti sono giuste.
//!
//! Gli adapter figli non devono ereditare la maschera: la libreria standard
//! **non** la azzera nel figlio — né con `posix_spawn`, che la lascia com'è,
//! né sul percorso `fork`+`exec` — quindi l'host la azzera esplicitamente fra
//! `fork` ed `exec` con [`clear_mask_in_child`], che per questo registra una
//! chiusura `pre_exec`: con una chiusura registrata `Command` non usa
//! `posix_spawn` e passa da `fork`+`exec`. Due prove di libreria lo mostrano
//! su un figlio qualsiasi, e una prova di processo (`tests/d15_shutdown.rs`)
//! verifica che un adapter avviato dal daemon termini con SIGTERM. Dentro un
//! processo di prova non è invece possibile leggere con `sigwait` un segnale
//! inviato a un solo thread senza rischiare l'intero eseguibile delle prove:
//! quella lettura è provata dal processo vero.

use std::ffi::c_int;
use std::io;

use super::{Shutdown, Source};

/// Come `pthread_sigmask` aggiunge un insieme alla maschera corrente e come
/// la sostituisce. I valori sono quelli dell'ABI di ogni sistema e in genere
/// **differiscono** fra macOS e Linux: 1 e 3 su macOS, 0 e 2 su Linux — con
/// glibc (`SIG_BLOCK` 0, `SIG_UNBLOCK` 1, `SIG_SETMASK` 2) come con musl — e
/// 1 e 3 di nuovo su Linux MIPS, l'unica architettura Linux con l'ABI di
/// macOS.
#[cfg(any(
    target_os = "macos",
    all(target_os = "linux", any(target_arch = "mips", target_arch = "mips64"))
))]
const HOW: (c_int, c_int) = (1, 3);
#[cfg(all(
    target_os = "linux",
    not(any(target_arch = "mips", target_arch = "mips64"))
))]
const HOW: (c_int, c_int) = (0, 2);

const SIG_BLOCK: c_int = HOW.0;
const SIG_SETMASK: c_int = HOW.1;

/// I tre segnali di arresto: stessi numeri su macOS e su Linux.
const SIGHUP: c_int = 1;
const SIGINT: c_int = 2;
const SIGTERM: c_int = 15;

/// Un segnale fuori dall'insieme, con lo stesso numero sulle due piattaforme:
/// alle prove, per verificare che la maschera non blocchi altro.
#[cfg(test)]
const SIGPIPE: c_int = 13;

/// Argomento non valido, stesso numero su macOS e su Linux: è l'errore fisso
/// di [`clear_mask`] quando `sigemptyset` fallisce.
const EINVAL: c_int = 22;

/// Insieme di segnali della libreria C, come buffer opaco.
#[repr(C, align(8))]
struct SignalSet([u8; 128]);

unsafe extern "C" {
    fn pthread_sigmask(how: c_int, set: *const SignalSet, previous: *mut SignalSet) -> c_int;
    fn sigemptyset(set: *mut SignalSet) -> c_int;
    fn sigaddset(set: *mut SignalSet, signal: c_int) -> c_int;
    fn sigwait(set: *const SignalSet, signal: *mut c_int) -> c_int;
    /// Soltanto alle prove: leggono la maschera con la libreria C.
    #[cfg(test)]
    fn sigismember(set: *const SignalSet, signal: c_int) -> c_int;
}

/// Azzera la maschera dei segnali nel processo che la chiama.
///
/// Gira nel figlio appena dopo `fork`, dove sono ammesse soltanto operazioni
/// asincrone rispetto ai segnali: non alloca e chiama soltanto due primitive
/// della libreria C che sono chiamate di sistema. Anche i suoi errori non
/// allocano: portano un codice di sistema, così come è la chiusura
/// `pre_exec` che la restituisce.
fn clear_mask() -> io::Result<()> {
    let mut empty = SignalSet([0u8; 128]);
    // SAFETY: siamo fra `fork` ed `exec`. `sigemptyset` si limita a scrivere
    // dentro il `sigset_t` in testa a `empty`, che è vivo per tutta la
    // chiamata e più grande di `sigset_t` su macOS e su Linux; non alloca, non
    // prende lock e non tocca altro stato del processo. L'errore non alloca
    // nemmeno: `sigemptyset` non restituisce un codice, quindi l'errore è
    // fisso e `io::Error::from_raw_os_error` è una funzione `const`.
    if unsafe { sigemptyset(&mut empty) } != 0 {
        return Err(io::Error::from_raw_os_error(EINVAL));
    }
    // SAFETY: `empty` è un insieme costruito con `sigemptyset`; `SIG_SETMASK`
    // sostituisce la maschera corrente e il terzo argomento nullo dichiara
    // che la maschera precedente non è richiesta. `pthread_sigmask` è una
    // chiamata di sistema: non alloca e non prende lock, e restituisce il
    // numero dell'errore senza scriverlo in `errno`; anche questo errore non
    // alloca.
    let code = unsafe { pthread_sigmask(SIG_SETMASK, &empty, std::ptr::null_mut()) };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code));
    }
    Ok(())
}

/// Fa sì che il processo figlio di `command` non erediti la maschera bloccata.
///
/// La maschera dei segnali è un attributo del thread e un figlio la eredita
/// dal genitore: la libreria standard non la azzera, né con `posix_spawn` né
/// sul percorso `fork`+`exec`. Senza questo passo un adapter avviato dal
/// daemon si porterebbe dietro SIGTERM, SIGINT e SIGHUP bloccati per sempre e
/// nessuno, fuori dal daemon, potrebbe fermarlo. L'azzeramento avviene nel
/// figlio, fra `fork` ed `exec`, e chiama soltanto primitive del tutto
/// equivalenti a una chiamata di sistema. La chiusura registrata porta
/// `Command` sul percorso `fork`+`exec`: `posix_spawn` non ha un punto in cui
/// eseguirla.
pub(crate) fn clear_mask_in_child(
    command: &mut std::process::Command,
) -> &mut std::process::Command {
    use std::os::unix::process::CommandExt;

    // SAFETY: la chiusura gira nel figlio appena dopo `fork`, in un processo a
    // un solo thread, e chiama soltanto `sigemptyset` e `pthread_sigmask`, che
    // non allocano, non prendono lock e non toccano altro stato del processo;
    // anche i suoi errori portano un codice di sistema senza allocare.
    unsafe {
        command.pre_exec(clear_mask);
    }
    command
}

/// I tre segnali di arresto, costruito con le sole primitive dell'insieme.
fn shutdown_set() -> io::Result<SignalSet> {
    let mut set = SignalSet([0u8; 128]);
    // SAFETY: `set` è vivo per tutta la chiamata, è allineato ad almeno
    // quanto `sigset_t` ed è più grande di `sigset_t` su macOS e su Linux;
    // `sigemptyset` scrive soltanto dentro il `sigset_t` in testa al buffer.
    if unsafe { sigemptyset(&mut set) } != 0 {
        return Err(io::Error::other("sigemptyset fallito"));
    }
    for signal in [SIGHUP, SIGINT, SIGTERM] {
        // SAFETY: come sopra; `signal` è il numero di un segnale valido.
        if unsafe { sigaddset(&mut set, signal) } != 0 {
            return Err(io::Error::other(format!(
                "sigaddset fallito per il segnale {signal}"
            )));
        }
    }
    Ok(set)
}

/// Blocca SIGTERM, SIGINT e SIGHUP nel thread che la chiama.
///
/// Va chiamata prima di creare qualunque thread: la maschera è un attributo
/// del thread e i thread nuovi la ereditano dal creatore. I segnali consegnati
/// restano in attesa finché un thread non li legge con [`await_signal`]. Una
/// seconda chiamata non cambia nulla.
pub fn block() -> io::Result<()> {
    let set = shutdown_set()?;
    // SAFETY: `set` contiene un insieme costruito con `sigemptyset` e
    // `sigaddset`; `SIG_BLOCK` aggiunge alla maschera corrente e il terzo
    // argomento nullo dichiara che la maschera precedente non è richiesta.
    // `pthread_sigmask` restituisce il numero dell'errore, non lo scrive in
    // `errno`.
    let code = unsafe { pthread_sigmask(SIG_BLOCK, &set, std::ptr::null_mut()) };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code));
    }
    Ok(())
}

/// Attende la consegna di uno dei tre segnali di arresto e ne restituisce la
/// sorgente.
///
/// L'attesa non ha scadenza e non è un'operazione in contesto di segnale: è un
/// thread come gli altri. Un segnale letto qui è consumato e non raggiunge
/// nessun altro thread.
pub fn await_signal() -> io::Result<Source> {
    let set = shutdown_set()?;
    let mut signal: c_int = 0;
    // SAFETY: `set` è un insieme valido e `signal` è una variabile locale
    // viva in cui `sigwait` scrive il numero del segnale consegnato. Come
    // `pthread_sigmask`, `sigwait` restituisce il numero dell'errore.
    let code = unsafe { sigwait(&set, &mut signal) };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code));
    }
    source_of(signal).ok_or_else(|| {
        io::Error::other(format!(
            "sigwait ha restituito il segnale {signal}, fuori dall'insieme atteso"
        ))
    })
}

fn source_of(signal: c_int) -> Option<Source> {
    match signal {
        SIGHUP => Some(Source::Sighup),
        SIGINT => Some(Source::Sigint),
        SIGTERM => Some(Source::Sigterm),
        _ => None,
    }
}

/// Avvia il thread che legge i segnali di arresto, dopo [`block`].
///
/// Alla prima consegna il thread chiede l'arresto ordinato con la sorgente
/// del segnale; alla seconda — ricevuta durante l'arresto — termina subito il
/// processo con codice 1, senza completare la sequenza: il sistema rilascia il
/// lock e l'esecuzione successiva recupera il residuo come dopo un arresto non
/// ordinato. Se l'attesa fallisce il thread lo segnala e termina: i segnali
/// restano bloccati e nessuno li legge, l'arresto ordinato resta disponibile
/// dal canale amministrativo.
pub fn watch(shutdown: Shutdown) -> io::Result<()> {
    std::thread::Builder::new()
        .name("totum-signals".to_owned())
        .spawn(move || signal_loop(shutdown))
        .map(|_| ())
}

fn signal_loop(shutdown: Shutdown) {
    let source = match await_signal() {
        Ok(source) => source,
        Err(error) => {
            eprintln!(
                "totum-daemon: attesa dei segnali di arresto fallita: {error}; l'arresto ordinato resta disponibile dal canale amministrativo"
            );
            return;
        }
    };
    shutdown.request(source);
    match await_signal() {
        Ok(_) => {}
        Err(error) => {
            eprintln!("totum-daemon: seconda attesa dei segnali di arresto fallita: {error}");
            return;
        }
    }
    eprintln!(
        "totum-daemon: secondo segnale di arresto ricevuto durante l'arresto ordinato; uscita immediata con codice 1"
    );
    std::process::exit(1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::time::{Duration, Instant};

    /// I valori di `SIG_BLOCK` e `SIG_SETMASK` attesi dall'ABI del sistema su
    /// cui la prova gira: quelli di macOS anche su Linux MIPS.
    #[cfg(any(
        target_os = "macos",
        all(target_os = "linux", any(target_arch = "mips", target_arch = "mips64"))
    ))]
    const EXPECTED_HOW: (c_int, c_int) = (1, 3);
    #[cfg(all(
        target_os = "linux",
        not(any(target_arch = "mips", target_arch = "mips64"))
    ))]
    const EXPECTED_HOW: (c_int, c_int) = (0, 2);

    /// Maschera dei segnali del thread corrente, letta con `pthread_sigmask`
    /// dalla libreria C: è il giudice indipendente sulle costanti di questo
    /// modulo.
    fn current_mask() -> io::Result<SignalSet> {
        let mut current = SignalSet([0u8; 128]);
        // SAFETY: con un insieme nullo `how` è ignorato e la maschera corrente
        // è scritta in `current`, vivo per tutta la chiamata e più grande di
        // `sigset_t`.
        let code = unsafe { pthread_sigmask(SIG_BLOCK, std::ptr::null(), &mut current) };
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code));
        }
        Ok(current)
    }

    /// Vero se `signal` è bloccato per il thread corrente, chiesto alla
    /// libreria C.
    fn blocked(signal: c_int) -> bool {
        let mask = current_mask().expect("maschera del thread letta");
        // SAFETY: `mask` è un insieme scritto da `pthread_sigmask` e
        // `signal` è il numero di un segnale valido.
        match unsafe { sigismember(&mask, signal) } {
            1 => true,
            0 => false,
            _ => panic!("sigismember fallito per il segnale {signal}"),
        }
    }

    /// Le primitive dell'insieme e della maschera riescono e sono ripetibili.
    /// Riguardano il solo thread che le chiama. La lettura con `sigwait` è
    /// provata dal processo vero in `tests/d15_shutdown.rs`.
    #[test]
    fn the_set_builds_and_the_mask_blocks_without_error() {
        shutdown_set().expect("insieme costruito");
        block().expect("maschera impostata");
        block().expect("la maschera si imposta una seconda volta");
        clear_mask().expect("maschera azzerata");
    }

    #[test]
    fn every_signal_of_the_set_has_its_source_and_no_other_has_one() {
        assert_eq!(source_of(SIGHUP), Some(Source::Sighup));
        assert_eq!(source_of(SIGINT), Some(Source::Sigint));
        assert_eq!(source_of(SIGTERM), Some(Source::Sigterm));
        assert_eq!(source_of(0), None);
        assert_eq!(source_of(9), None);
        // Le costanti sono quelle del sistema su cui la prova gira.
        assert_eq!((SIG_BLOCK, SIG_SETMASK), EXPECTED_HOW);
        assert_eq!((SIGHUP, SIGINT, SIGTERM), (1, 2, 15));
        assert_eq!(std::mem::size_of::<SignalSet>(), 128);
        assert_eq!(std::mem::align_of::<SignalSet>(), 8);
    }

    /// È la libreria C, non le costanti, a dire se la maschera è quella
    /// giusta: dopo [`block`] i tre segnali risultano bloccati e nient'altro,
    /// dopo l'azzeramento nessuno lo è. Con i valori di macOS su Linux
    /// `block` non bloccherebbe nulla e l'azzeramento fallirebbe con `EINVAL`.
    #[test]
    fn the_mask_blocks_the_three_signals_and_the_reset_clears_it() {
        for signal in [SIGHUP, SIGINT, SIGTERM, SIGPIPE] {
            assert!(
                !blocked(signal),
                "il segnale {signal} non è bloccato prima di `block`"
            );
        }
        block().expect("maschera impostata");
        for signal in [SIGHUP, SIGINT, SIGTERM] {
            assert!(
                blocked(signal),
                "il segnale {signal} è bloccato dopo `block`"
            );
        }
        assert!(
            !blocked(SIGPIPE),
            "un segnale fuori dall'insieme non è bloccato"
        );
        clear_mask().expect("maschera azzerata");
        for signal in [SIGHUP, SIGINT, SIGTERM] {
            assert!(
                !blocked(signal),
                "il segnale {signal} non è più bloccato dopo l'azzeramento"
            );
        }
    }

    /// Termina un figlio con SIGTERM e attende la sua fine.
    fn terminate(
        child: &mut std::process::Child,
        patience: Duration,
    ) -> Option<std::process::ExitStatus> {
        rustix::process::kill_process(
            rustix::process::Pid::from_raw(i32::try_from(child.id()).expect("PID del figlio"))
                .expect("PID del figlio"),
            rustix::process::Signal::TERM,
        )
        .expect("SIGTERM al figlio");
        let deadline = Instant::now() + patience;
        loop {
            if let Some(status) = child.try_wait().expect("stato del figlio") {
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn cleanup(mut child: std::process::Child) {
        let _ = child.kill();
        let _ = child.wait();
    }

    /// Un figlio avviato da un thread con i segnali di arresto bloccati li
    /// erediterebbe e SIGTERM non lo fermerebbe mai: con
    /// [`clear_mask_in_child`] la maschera del figlio è quella predefinita.
    #[test]
    fn a_child_spawned_from_a_thread_with_blocked_signals_keeps_the_default_mask() {
        block().expect("i segnali sono bloccati in questo thread");
        let mut child = clear_mask_in_child(std::process::Command::new("sleep").arg("30"))
            .spawn()
            .expect("figlio avviato");
        let Some(status) = terminate(&mut child, Duration::from_secs(5)) else {
            cleanup(child);
            panic!("SIGTERM deve terminare il figlio: la maschera bloccata non è ereditata");
        };
        assert_eq!(
            status.signal(),
            Some(SIGTERM),
            "il figlio muore per SIGTERM, cioè non lo aveva bloccato"
        );
    }

    /// Controllo negativo della prova precedente: senza l'azzeramento esplicito
    /// la libreria standard lascia al figlio la maschera del thread che lo ha
    /// avviato, e SIGTERM resta in attesa senza concludersi.
    #[test]
    fn without_the_reset_the_child_inherits_the_blocked_mask() {
        block().expect("i segnali sono bloccati in questo thread");
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("figlio");
        if let Some(status) = terminate(&mut child, Duration::from_millis(500)) {
            cleanup(child);
            panic!("senza l'azzeramento il figlio non deve terminare con SIGTERM: {status}");
        }
        assert!(
            child.try_wait().expect("stato del figlio").is_none(),
            "il figlio è ancora vivo con SIGTERM in attesa"
        );
        cleanup(child);
    }
}
