//! Processi figli con scadenza: ambiente costruito, uscita limitata,
//! terminazione allo scadere.
//!
//! I processi `claude` figli ricevono un ambiente costruito, non ereditato:
//! `HOME` (se dato) e `PATH=/usr/bin:/bin`. L'uscita standard si legge fino a
//! un limite, quella di errore si scarta: un `claude` loquace non deve
//! allagare lo stderr dell'adapter, che l'host drena con un limite. Mentre il
//! figlio corre, chi attende può servire gli eventi arrivati nel frattempo e
//! interrompere l'attesa.

use std::ffi::OsString;
use std::io::{self, ErrorKind, Read};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// `PATH` dei processi `claude` figli.
pub(crate) const CHILD_PATH: &str = "/usr/bin:/bin";

/// Intervallo fra un controllo e l'altro dell'uscita del figlio.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Dimensione del blocco di lettura dell'uscita del figlio.
const READ_CHUNK: usize = 8192;

/// Programma da avviare e ambiente costruito per i suoi processi.
#[derive(Debug, Clone)]
pub(crate) struct ChildSpec {
    /// Percorso assoluto dell'eseguibile.
    pub(crate) program: PathBuf,
    /// Valore di `HOME`, se dato.
    pub(crate) home: Option<OsString>,
}

/// Esito dell'esecuzione di un figlio.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ChildResult {
    /// Uscita con 0 e uscita standard completa.
    Stdout(Vec<u8>),
    /// Avvio fallito, uscita diversa da 0, scadenza o uscita oltre il limite.
    Failed,
    /// Interrotto da chi attendeva: il figlio è stato terminato.
    Aborted,
}

/// Cosa deve fare l'attesa dopo un controllo di chi attende.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Control {
    Continue,
    Stop,
}

/// Errore di lettura dell'uscita del figlio.
#[derive(Debug, PartialEq, Eq)]
enum ReadFault {
    Overflow,
    Io,
}

/// Avvia il figlio e attende la sua fine fino a `budget`.
///
/// `tick` viene chiamato a ogni controllo dell'uscita del figlio: può servire
/// gli eventi arrivati nel frattempo e chiedere l'interruzione con
/// [`Control::Stop`]. Allo scadere, all'interruzione e a ogni esito non
/// riuscito il figlio viene terminato e recuperato.
pub(crate) fn run<E>(
    spec: &ChildSpec,
    args: &[OsString],
    budget: Duration,
    stdout_limit: usize,
    mut tick: impl FnMut() -> Result<Control, E>,
) -> Result<ChildResult, E> {
    let mut child = match spawn(spec, args) {
        Ok(child) => child,
        Err(_) => return Ok(ChildResult::Failed),
    };
    let (sender, receiver) = mpsc::channel();
    let reader = child.stdout.take().and_then(|stdout| {
        thread::Builder::new()
            .name("totum-cc-child-stdout".to_owned())
            .spawn(move || {
                let _ = sender.send(read_limited(stdout, stdout_limit));
            })
            .ok()
    });
    if reader.is_none() {
        terminate(&mut child);
        return Ok(ChildResult::Failed);
    }
    let deadline = Instant::now() + budget;
    let mut output: Option<Result<Vec<u8>, ReadFault>> = None;
    let status = loop {
        if output.is_none() {
            match receiver.try_recv() {
                Ok(read) => output = Some(read),
                Err(mpsc::TryRecvError::Empty) => {}
                // Il lettore è terminato senza consegnare: l'uscita manca.
                Err(mpsc::TryRecvError::Disconnected) => break None,
            }
            // Uscita oltre il limite: non si aspetta la scadenza per accorgersene.
            if matches!(output, Some(Err(_))) {
                break None;
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => break None,
        }
        if Instant::now() >= deadline {
            break None;
        }
        match tick() {
            Err(error) => {
                terminate(&mut child);
                return Err(error);
            }
            Ok(Control::Stop) => {
                terminate(&mut child);
                return Ok(ChildResult::Aborted);
            }
            Ok(Control::Continue) => {}
        }
        thread::sleep(POLL_INTERVAL);
    };
    if !status.is_some_and(|status| status.success()) {
        terminate(&mut child);
        return Ok(ChildResult::Failed);
    }
    // A processo terminato l'uscita si chiude: se non è ancora arrivata si
    // attende entro la scadenza, con un minimo di grazia per un figlio uscito
    // appena prima di essa.
    let output = match output {
        Some(read) => Some(read),
        None => {
            let left = deadline.saturating_duration_since(Instant::now());
            receiver.recv_timeout(left.max(OUTPUT_GRACE)).ok()
        }
    };
    Ok(match output {
        Some(Ok(stdout)) => ChildResult::Stdout(stdout),
        _ => ChildResult::Failed,
    })
}

/// Attesa minima dell'uscita di un figlio già terminato.
const OUTPUT_GRACE: Duration = Duration::from_millis(500);

/// Avvia il figlio con l'ambiente costruito e la sola uscita standard catturata.
fn spawn(spec: &ChildSpec, args: &[OsString]) -> io::Result<Child> {
    let mut command = Command::new(&spec.program);
    command
        .args(args)
        .env_clear()
        .env("PATH", CHILD_PATH)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(home) = &spec.home {
        command.env("HOME", home);
    }
    command.spawn()
}

/// Termina il figlio e lo recupera, qualunque sia il suo stato.
fn terminate(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Legge fino alla fine del flusso; oltre `limit` byte si segnala subito.
fn read_limited<R: Read>(mut reader: R, limit: usize) -> Result<Vec<u8>, ReadFault> {
    let mut bytes = Vec::new();
    let mut buffer = [0u8; READ_CHUNK];
    loop {
        let room = limit + 1 - bytes.len();
        let chunk = buffer.len().min(room);
        match reader.read(&mut buffer[..chunk]) {
            Ok(0) => return Ok(bytes),
            Ok(read) => {
                bytes.extend_from_slice(&buffer[..read]);
                if bytes.len() > limit {
                    return Err(ReadFault::Overflow);
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => return Err(ReadFault::Io),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn sh(script: &str) -> (ChildSpec, Vec<OsString>) {
        (
            ChildSpec {
                program: PathBuf::from("/bin/sh"),
                home: None,
            },
            vec!["-c".into(), script.into()],
        )
    }

    fn ok() -> Result<Control, ()> {
        Ok(Control::Continue)
    }

    #[test]
    fn a_successful_child_returns_its_stdout() {
        let (spec, args) = sh("printf 'abc'; printf 'boom' >&2");
        let started = Instant::now();
        let result = run(&spec, &args, Duration::from_secs(5), 1024, ok).expect("tick");
        assert_eq!(result, ChildResult::Stdout(b"abc".to_vec()));
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_failing_child_is_a_failure() {
        let (spec, args) = sh("exit 3");
        assert_eq!(
            run(&spec, &args, Duration::from_secs(5), 1024, ok).expect("tick"),
            ChildResult::Failed
        );
        let (missing, args) = (
            ChildSpec {
                program: PathBuf::from("/nonexistent/claude"),
                home: None,
            },
            Vec::new(),
        );
        assert_eq!(
            run(&missing, &args, Duration::from_secs(5), 1024, ok).expect("tick"),
            ChildResult::Failed
        );
    }

    #[test]
    fn a_stalled_child_is_terminated_at_the_deadline() {
        let (spec, args) = sh("sleep 5");
        let started = Instant::now();
        let result = run(&spec, &args, Duration::from_millis(150), 1024, ok).expect("tick");
        assert_eq!(result, ChildResult::Failed);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "il figlio è stato terminato"
        );
    }

    #[test]
    fn an_oversized_stdout_is_a_failure_before_the_deadline() {
        let (spec, args) = sh("while true; do printf '0123456789abcdef'; done");
        let started = Instant::now();
        let result = run(&spec, &args, Duration::from_secs(5), 1024, ok).expect("tick");
        assert_eq!(result, ChildResult::Failed);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "il limite scatta subito"
        );
    }

    #[test]
    fn the_wait_can_stop_or_fail_from_the_tick() {
        let (spec, args) = sh("sleep 5");
        let mut ticks = 0;
        let result = run(&spec, &args, Duration::from_secs(5), 1024, || {
            ticks += 1;
            Ok::<Control, ()>(if ticks >= 3 {
                Control::Stop
            } else {
                Control::Continue
            })
        })
        .expect("tick");
        assert_eq!(result, ChildResult::Aborted);
        assert_eq!(ticks, 3);
        let result = run::<&str>(&spec, &args, Duration::from_secs(5), 1024, || Err("guasto"));
        assert_eq!(result, Err("guasto"));
    }

    #[test]
    fn the_child_receives_a_constructed_environment() {
        let mut spec = ChildSpec {
            program: PathBuf::from("/bin/sh"),
            home: Some("/t/home".into()),
        };
        let args: Vec<OsString> = vec!["-c".into(), "printf '%s|%s' \"$HOME\" \"$PATH\"".into()];
        let result = run(&spec, &args, Duration::from_secs(5), 1024, ok).expect("tick");
        assert_eq!(
            result,
            ChildResult::Stdout(b"/t/home|/usr/bin:/bin".to_vec())
        );
        spec.home = None;
        let result = run(&spec, &args, Duration::from_secs(5), 1024, ok).expect("tick");
        assert_eq!(result, ChildResult::Stdout(b"|/usr/bin:/bin".to_vec()));
    }
}
