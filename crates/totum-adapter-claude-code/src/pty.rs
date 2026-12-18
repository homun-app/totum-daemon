//! Pseudo-terminale minimale per la consegna del resume (M6.2).
//!
//! `claude --resume` richiede un terminale: senza TTY rifiuta la consegna.
//! Questo modulo apre un `forkpty`, esegue il programma con `execve` nella
//! directory della sessione e legge il terminale del figlio fino a una riga
//! attesa, alla fine del processo o a un limite dichiarato; poi chiude il
//! figlio (e il suo gruppo) e raccoglie il codice d'uscita. Il resto del crate
//! continua a vietare `unsafe`.
//!
//! # Perché è sicuro
//!
//! - `forkpty`, `execve`, `chdir`, `_exit`, `waitpid` e `kill` sono le sole
//!   funzioni esterne; i loro prototipi corrispondono a `libc` su macOS e
//!   Linux (glibc ≥ 2.34 per `forkpty`).
//! - Tutti i puntatori passati al figlio sono costruiti **prima** della
//!   `forkpty` e restano validi per la sua vita: `CString` e `Vec` puntatori
//!   non vengono liberati prima della `execve`.
//! - Fra `forkpty` e `execve` il figlio esegue soltanto `chdir`, `execve` e
//!   `_exit`: nessuna funzione non asincrona, nessun distruttore di Rust.
//! - Il descrittore del master passa alla `File` del lettore appena creato, e
//!   il lettore è l'unico proprietario: nessun doppio `close`.
//! - `waitpid` e `kill` ricevono il `pid` restituito dalla `forkpty` e sono
//!   chiamati dal solo thread del sender.
//!
//! # Perché è prudente
//!
//! Un figlio senza TTY rifiuta; un figlio che non termina non resta vivo oltre
//! il limite dichiarato: prima `SIGTERM` al gruppo (il capogruppo è il figlio
//! di `forkpty`), poi `SIGKILL`, poi la raccolta.

#![allow(unsafe_code)]

use std::ffi::{CString, OsStr, OsString};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::io::FromRawFd;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::child::CHILD_PATH;

/// Tetto dell'uscita letta dal terminale: oltre, la lettura continua (per non
/// bloccare il figlio) ma non si accumula nulla.
pub(crate) const READ_LIMIT: usize = 64 * 1024;

/// Vita massima di un sender (specifica, «Consegna»).
pub(crate) const RUN_LIMIT: Duration = Duration::from_secs(10);

/// Intervallo fra un controllo e l'altro dell'uscita e del figlio.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Tempo concesso a `SIGTERM` prima di `SIGKILL`.
const TERM_GRACE: Duration = Duration::from_millis(500);

const READ_CHUNK: usize = 4096;

const SIGKILL: i32 = 9;
const SIGTERM: i32 = 15;
/// `waitpid` senza attesa.
const WNOHANG: i32 = 1;
/// Un segnale ha interrotto la chiamata (POSIX: 4 su macOS e Linux).
const EINTR: i32 = 4;
/// Nessun figlio da raccogliere (POSIX: 10 su macOS e Linux).
#[cfg(test)]
const ECHILD: i32 = 10;

/// Codice d'uscita del figlio la cui directory non si apre.
const EXIT_CHDIR: i32 = 126;
/// Codice d'uscita del figlio la cui `execve` fallisce.
const EXIT_EXEC: i32 = 127;

unsafe extern "C" {
    fn forkpty(amaster: *mut i32, name: *mut u8, termp: *const u8, winp: *const u8) -> i32;
    fn execve(path: *const u8, argv: *const *const u8, envp: *const *const u8) -> i32;
    fn chdir(path: *const u8) -> i32;
    fn _exit(status: i32) -> !;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn kill(pid: i32, signal: i32) -> i32;
}

/// Come è finita l'esecuzione del figlio.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// La riga attesa è stata letta: il figlio è stato chiuso.
    Delivered,
    /// Il figlio è uscito da sé: il codice, se lo ha dato.
    Exited(Option<i32>),
    /// Il limite è scaduto: il figlio è stato chiuso.
    TimedOut,
}

/// Esito di un'esecuzione: come è finita, l'uscita letta e il `pid` del figlio
/// (già raccolto).
#[derive(Debug)]
pub(crate) struct Outcome {
    pub(crate) end: End,
    pub(crate) output: Vec<u8>,
    /// Alle prove serve per affermare che il figlio non è più vivo.
    #[cfg(test)]
    pub(crate) pid: i32,
}

/// Una voce `NOME=valore` dell'ambiente, se rappresentabile come `CString`.
fn variable(name: &OsStr, value: &OsStr) -> Option<CString> {
    let mut entry = name.as_bytes().to_vec();
    entry.push(b'=');
    entry.extend_from_slice(value.as_bytes());
    CString::new(entry).ok()
}

/// Esegue `program` con gli argomenti dati, nella directory `cwd`, sotto un
/// pseudo-terminale. `home` sostituisce `HOME` nell'ambiente ereditato.
/// `delivery` riconosce nell'uscita accumulata la riga che chiude l'attesa.
/// `limit` è la vita massima del figlio.
pub(crate) fn run(
    program: &Path,
    args: &[OsString],
    cwd: &Path,
    home: Option<&OsStr>,
    limit: Duration,
    mut delivery: impl FnMut(&[u8]) -> bool,
) -> io::Result<Outcome> {
    // Tutto ciò che il figlio usa è costruito qui, prima della forkpty.
    let path = CString::new(program.as_os_str().as_bytes())
        .map_err(|_| io::Error::other("percorso non rappresentabile"))?;
    let directory = CString::new(cwd.as_os_str().as_bytes())
        .map_err(|_| io::Error::other("directory non rappresentabile"))?;
    let mut argv: Vec<CString> = Vec::with_capacity(args.len() + 1);
    argv.push(path.clone());
    for arg in args {
        argv.push(
            CString::new(arg.as_bytes())
                .map_err(|_| io::Error::other("argomento non rappresentabile"))?,
        );
    }
    // L'ambiente del sender è quello dell'adapter: l'autenticazione di
    // Claude Code esiste solo così (specifica, «Evidenze di partenza»). Il
    // `--home` esplicito prevale, come per gli altri figli, e `PATH` non può
    // mancare.
    let mut envp: Vec<CString> = Vec::new();
    let mut has_path = false;
    for (name, value) in std::env::vars_os() {
        if home.is_some() && name == "HOME" {
            continue;
        }
        has_path |= name == "PATH";
        if let Some(entry) = variable(&name, &value) {
            envp.push(entry);
        }
    }
    if let Some(home) = home
        && let Some(entry) = variable(OsStr::new("HOME"), home)
    {
        envp.push(entry);
    }
    if !has_path && let Some(entry) = variable(OsStr::new("PATH"), OsStr::new(CHILD_PATH)) {
        envp.push(entry);
    }
    let argv_ptrs: Vec<*const u8> = argv
        .iter()
        .map(|arg| arg.as_ptr() as *const u8)
        .chain(std::iter::once(std::ptr::null()))
        .collect();
    let envp_ptrs: Vec<*const u8> = envp
        .iter()
        .map(|entry| entry.as_ptr() as *const u8)
        .chain(std::iter::once(std::ptr::null()))
        .collect();

    let mut master: i32 = -1;
    // SAFETY: i puntatori restano validi fino alla `execve`, eseguita dal solo
    // figlio; fra la forkpty e la execve il figlio non tocca altri oggetti.
    let pid = unsafe {
        forkpty(
            &mut master,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if pid < 0 {
        return Err(io::Error::last_os_error());
    }
    if pid == 0 {
        // SAFETY: il figlio esegue soltanto chiamate asincrone e non torna.
        unsafe {
            if chdir(directory.as_ptr() as *const u8) != 0 {
                _exit(EXIT_CHDIR);
            }
            execve(
                path.as_ptr() as *const u8,
                argv_ptrs.as_ptr(),
                envp_ptrs.as_ptr(),
            );
            _exit(EXIT_EXEC);
        }
    }

    // SAFETY: `master` è un descrittore aperto della forkpty, posseduto da
    // questa sola `File` e chiuso dal lettore alla fine della lettura.
    let mut terminal = unsafe { File::from_raw_fd(master) };
    let (chunks, receiver) = mpsc::channel();
    let reader = thread::Builder::new()
        .name("totum-cc-pty".to_owned())
        .spawn(move || {
            let mut buffer = [0u8; READ_CHUNK];
            loop {
                match terminal.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => {
                        if chunks.send(buffer[..read].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    // `EIO` (Linux) o errore dopo la chiusura del figlio: fine.
                    Err(_) => break,
                }
            }
        });
    if reader.is_err() {
        // Senza lettore il figlio non serve più: si chiude e si raccoglie
        // prima dell'errore, invece di lasciarlo vivo e non raccolto
        // (rilievo M2 della revisione dell'8 dicembre 2026).
        terminate(pid);
        return Err(io::Error::other("thread del terminale non avviato"));
    }

    let deadline = Instant::now() + limit;
    let mut output: Vec<u8> = Vec::new();
    let end = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break End::TimedOut;
        }
        match receiver.recv_timeout(left.min(POLL_INTERVAL)) {
            Ok(chunk) => {
                let room = READ_LIMIT.saturating_sub(output.len());
                output.extend_from_slice(&chunk[..chunk.len().min(room)]);
                if delivery(&output) {
                    break End::Delivered;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            // Il terminale è chiuso: il figlio è uscito (o sta uscendo).
            Err(RecvTimeoutError::Disconnected) => break wait_end(pid, deadline),
        }
    };
    // Il figlio non deve sopravvivere alla consegna né al limite.
    if !matches!(end, End::Exited(_)) {
        terminate(pid);
    }
    Ok(Outcome {
        end,
        output,
        #[cfg(test)]
        pid,
    })
}

/// Attende senza bloccare: se il figlio è stato raccolto e con quale codice.
fn reap(pid: i32) -> (bool, Option<i32>) {
    let mut status: i32 = 0;
    // SAFETY: `pid` è il figlio della forkpty e `status` un puntatore valido.
    let waited = unsafe { waitpid(pid, &mut status, WNOHANG) };
    match waited {
        // Raccolto ora: codice d'uscita se è uscito normalmente.
        1.. => (true, (status & 0x7f == 0).then_some((status >> 8) & 0xff)),
        // Ancora vivo.
        0 => (false, None),
        // Interrotto da un segnale: si riproverà al controllo successivo; un
        // `ECHILD` o un `pid` estraneo valgono invece come già raccolto
        // (rilievo M7 della revisione dell'8 dicembre 2026).
        _ => {
            if std::io::Error::last_os_error().raw_os_error() == Some(EINTR) {
                (false, None)
            } else {
                (true, None)
            }
        }
    }
}

/// Dopo la chiusura del terminale: attende la fine del figlio entro il limite.
fn wait_end(pid: i32, deadline: Instant) -> End {
    loop {
        let (reaped, code) = reap(pid);
        if reaped {
            return End::Exited(code);
        }
        if Instant::now() >= deadline {
            return End::TimedOut;
        }
        thread::sleep(POLL_INTERVAL);
    }
}

/// Chiude il figlio e il suo gruppo: `SIGTERM`, un'attesa breve, poi
/// `SIGKILL`; infine lo raccoglie.
fn terminate(pid: i32) {
    // SAFETY: `pid` è il figlio della forkpty, capogruppo del nuovo gruppo
    // (forkpty chiama `setsid`): il segnale raggiunge lui e i suoi figli.
    unsafe {
        kill(-pid, SIGTERM);
    }
    let deadline = Instant::now() + TERM_GRACE;
    while Instant::now() < deadline {
        if reap(pid).0 {
            return;
        }
        thread::sleep(POLL_INTERVAL);
    }
    // SAFETY: come sopra; `SIGKILL` non può essere ignorato.
    unsafe {
        kill(-pid, SIGKILL);
        let mut status: i32 = 0;
        waitpid(pid, &mut status, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: Duration = Duration::from_secs(5);

    fn shell(text: &str) -> Vec<OsString> {
        vec![OsString::from("-c"), OsString::from(text.to_owned())]
    }

    fn run_sh(cwd: &Path, text: &str, limit: Duration) -> Outcome {
        run(Path::new("/bin/sh"), &shell(text), cwd, None, limit, |_| {
            false
        })
        .expect("pty")
    }

    #[test]
    fn b08_the_output_and_the_exit_code_are_reported() {
        let tmp = std::env::temp_dir();
        let outcome = run_sh(&tmp, "printf ciao", SHORT);
        assert_eq!(outcome.end, End::Exited(Some(0)));
        assert!(outcome.output.starts_with(b"ciao"), "{:?}", outcome.output);

        let outcome = run_sh(&tmp, "exit 3", SHORT);
        assert_eq!(outcome.end, End::Exited(Some(3)));
    }

    #[test]
    fn b08_the_child_runs_in_the_given_directory() {
        let dir = std::env::temp_dir().join("totum-pty-cwd");
        let _ = std::fs::create_dir_all(&dir);
        let outcome = run_sh(&dir, "pwd", SHORT);
        let printed = String::from_utf8_lossy(&outcome.output);
        let expected = dir
            .canonicalize()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|_| dir.display().to_string());
        assert!(printed.contains(&expected), "{printed:?} != {expected:?}");
    }

    #[test]
    fn b08_the_child_owns_a_terminal() {
        let tmp = std::env::temp_dir();
        let outcome = run_sh(&tmp, "if [ -t 0 ]; then exit 0; else exit 9; fi", SHORT);
        assert_eq!(outcome.end, End::Exited(Some(0)));
    }

    #[test]
    fn b08_a_child_that_prints_the_line_is_delivered_and_stopped() {
        let tmp = std::env::temp_dir();
        let outcome = run(
            Path::new("/bin/sh"),
            &shell("echo 'Sent your prompt to the background session'; sleep 60"),
            &tmp,
            None,
            RUN_LIMIT,
            |output| String::from_utf8_lossy(output).contains("Sent your prompt"),
        )
        .expect("pty");
        assert_eq!(outcome.end, End::Delivered);
        // Il figlio è stato chiuso e raccolto: non è più vivo.
        let mut status: i32 = 0;
        // SAFETY: `pid` del figlio già raccolto; il risultato è `-1`.
        let waited = unsafe { waitpid(outcome.pid, &mut status, WNOHANG) };
        assert_eq!(waited, -1, "the child was not reaped");
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(ECHILD),
            "the waitpid failure must be ECHILD, not EINTR"
        );
    }

    #[test]
    fn b08_a_child_that_does_not_terminate_is_stopped_at_the_limit() {
        let tmp = std::env::temp_dir();
        let started = Instant::now();
        let outcome = run(
            Path::new("/bin/sh"),
            &shell("echo alive; sleep 60"),
            &tmp,
            None,
            Duration::from_millis(300),
            |_| false,
        )
        .expect("pty");
        assert_eq!(outcome.end, End::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(5));
        let mut status: i32 = 0;
        // SAFETY: come sopra.
        let waited = unsafe { waitpid(outcome.pid, &mut status, WNOHANG) };
        assert_eq!(waited, -1, "the child was not reaped");
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(ECHILD),
            "the waitpid failure must be ECHILD, not EINTR"
        );
    }

    #[test]
    fn b08_a_child_that_cannot_exec_reports_127() {
        let tmp = std::env::temp_dir();
        let outcome = run(
            Path::new("/nonexistent/program"),
            &[],
            &tmp,
            None,
            SHORT,
            |_| false,
        )
        .expect("pty");
        assert_eq!(outcome.end, End::Exited(Some(127)));
    }

    #[test]
    fn b08_the_home_argument_replaces_the_inherited_one() {
        let tmp = std::env::temp_dir();
        let outcome = run(
            Path::new("/bin/sh"),
            &shell("printf '%s' \"$HOME\""),
            &tmp,
            Some(OsStr::new("/t/pty-home")),
            SHORT,
            |_| false,
        )
        .expect("pty");
        assert_eq!(outcome.end, End::Exited(Some(0)));
        assert!(
            outcome.output.starts_with(b"/t/pty-home"),
            "{:?}",
            outcome.output
        );
    }
}
