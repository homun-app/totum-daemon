//! Osservazione del daemon e azioni su di esso: la vista condivisa fra le
//! finestre, il thread che la tiene aggiornata e i flussi di avvio, arresto,
//! riavvio, elenco e revoca.
//!
//! L'applicazione non contiene il daemon: lo guarda dal canale amministrativo
//! e lo governa con i messaggi di D14 e D15. La vista vive in un solo posto —
//! [`Monitor`] — e ogni cambiamento è annunciato una volta sola, a chi ascolta
//! l'evento `daemon-status`; la webview non fa polling.
//!
//! Le funzioni qui sono bloccanti — attendono la prontezza o l'arresto — e
//! girano fuori dal thread dell'interfaccia: i comandi Tauri le chiamano su un
//! thread di lavoro.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use totum_contract::{AdminMessage, ListControllers, RevokeController};

use super::channel::{self, Presence, launch};
use super::error::{self, DaemonError};
use super::view::{ControllerListView, ControllerRevokedView, DaemonView, reconcile};

/// Quanto passa fra due osservazioni del thread.
pub const POLL: Duration = Duration::from_secs(2);

/// Scadenza dell'avvio: quella di `totum daemon start` (D15).
pub const START_TIMEOUT: Duration = launch::TIMEOUT;

/// Quanto attendere che l'endpoint smetta di rispondere dopo `shutdown`: la
/// stessa attesa di `totum daemon stop`.
pub const STOP_TIMEOUT: Duration = Duration::from_secs(15);

/// Chi riceve una vista nuova: quella che se ne va e quella che arriva.
pub type OnChange = Box<dyn Fn(&DaemonView, &DaemonView) + Send + Sync>;

/// La vista del daemon, condivisa fra il thread di osservazione, i comandi e
/// le finestre.
pub struct Monitor {
    view: Mutex<DaemonView>,
    on_change: OnChange,
    wake: Sender<()>,
    inbox: Mutex<Option<Receiver<()>>>,
    halt: AtomicBool,
}

impl Monitor {
    /// Crea il monitor con una prima osservazione, così la vista non è mai
    /// una presunzione: chi la legge trova sempre ciò che il canale ha detto.
    pub fn new(on_change: OnChange) -> Self {
        let (wake, inbox) = mpsc::channel();
        Self {
            view: Mutex::new(probe()),
            on_change,
            wake,
            inbox: Mutex::new(Some(inbox)),
            halt: AtomicBool::new(false),
        }
    }

    /// L'ultima vista.
    pub fn current(&self) -> DaemonView {
        locked(&self.view).clone()
    }

    /// Sostituisce la vista con quella data, senza passarci per
    /// [`reconcile`]: è il comando che apre una fase transitiva o che ne
    /// pubblica l'esito con un'osservazione fresca. Una vista identica alla
    /// corrente non è un cambiamento e non viene annunciata.
    pub fn publish(&self, next: DaemonView) {
        let mut current = locked(&self.view);
        if *current == next {
            return;
        }
        let previous = std::mem::replace(&mut *current, next.clone());
        drop(current);
        (self.on_change)(&previous, &next);
    }

    /// Un'osservazione del thread: la vista corrente è sostituita soltanto se
    /// [`reconcile`] lo dice, e soltanto allora la vista nuova è annunciata.
    pub fn observe(&self) {
        let observed = probe();
        let mut current = locked(&self.view);
        let Some(next) = reconcile(&current, &observed) else {
            return;
        };
        let previous = std::mem::replace(&mut *current, next);
        drop(current);
        (self.on_change)(&previous, &observed);
    }

    /// Osserva subito e pubblica l'esito: chiude una fase transitiva con ciò
    /// che il canale dice in questo momento, anche se non è ciò che il
    /// comando sperava.
    fn settle(&self) -> DaemonView {
        let observed = probe();
        self.publish(observed.clone());
        observed
    }

    /// Chiede al thread di osservare al più presto, senza attendere il
    /// periodo: è ciò che avviene quando una finestra viene mostrata.
    pub fn wake(&self) {
        let _ = self.wake.send(());
    }

    /// Ferma il thread di osservazione al giro successivo.
    pub fn halt(&self) {
        self.halt.store(true, Ordering::Relaxed);
        self.wake();
    }

    fn halted(&self) -> bool {
        self.halt.load(Ordering::Relaxed)
    }

    /// Avvia il thread che osserva il daemon ogni [`POLL`], o prima se
    /// qualcuno lo sveglia, e annuncia soltanto i cambiamenti. Un secondo
    /// avvio non fa nulla: un monitor ha un solo osservatore.
    pub fn spawn_observer(self: &Arc<Self>) -> JoinHandle<()> {
        let inbox = locked(&self.inbox).take();
        let monitor = Arc::clone(self);
        thread::spawn(move || observer(monitor, inbox))
    }
}

fn observer(monitor: Arc<Monitor>, inbox: Option<Receiver<()>>) {
    let Some(inbox) = inbox else {
        return;
    };
    loop {
        if monitor.halted() {
            return;
        }
        monitor.observe();
        match inbox.recv_timeout(POLL) {
            Ok(()) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

// Le callback dell'interfaccia non hanno un chiamante a cui restituire un
// errore: un lock avvelenato da un altro thread si usa lo stesso.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Ciò che il canale dice in questo momento, come vista.
pub fn probe() -> DaemonView {
    let endpoint = match channel::status_endpoint() {
        Ok(endpoint) => endpoint,
        Err(error) => {
            return DaemonView::Error {
                kind: channel::kind_of(&error),
                message: error.to_string(),
            };
        }
    };
    match channel::query_status(&endpoint) {
        Ok(report) => DaemonView::from(&report),
        // Radice o endpoint assenti, connessione rifiutata: nessun daemon.
        Err(error) if channel::absent(&error) => DaemonView::Stopped,
        Err(error) => DaemonView::Error {
            kind: channel::kind_of(&error),
            message: error.to_string(),
        },
    }
}

/// Esito di una richiesta di arresto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShutdownOutcome {
    /// Nessun daemon rispondeva: nulla c'era da fermare.
    NotRunning,
    /// `shutdownAccepted` è arrivato e l'endpoint ha smesso di rispondere.
    Stopped,
}

/// Chiede l'arresto ordinato (D15) e attende che l'endpoint smetta di
/// rispondere, come `totum daemon stop`.
///
/// Con radice o endpoint assenti nessun daemon è in esecuzione. Un endpoint che
/// c'è ma non dà una risposta valida non riceve nulla: non è uno stato chiaro.
pub fn shutdown(timeout: Duration) -> Result<ShutdownOutcome, DaemonError> {
    let endpoint = match channel::presence() {
        Presence::Running(endpoint) => endpoint,
        Presence::Absent => return Ok(ShutdownOutcome::NotRunning),
        Presence::Failed(error) => return Err(DaemonError::Admin(error)),
    };
    match channel::request_shutdown(&endpoint) {
        Ok(()) => {}
        // Scomparso fra la domanda e la richiesta di arresto: l'esito è
        // quello richiesto e l'attesa che segue lo verifica.
        Err(error) if channel::absent(&error) => {}
        Err(error) => return Err(DaemonError::Admin(error)),
    }
    let deadline = Instant::now() + timeout;
    loop {
        // Non rispondere è non rispondere con un `statusReport` valido: anche
        // un endpoint che accetta la connessione e tace ha smesso di servire.
        if channel::query_status(&endpoint).is_err() {
            return Ok(ShutdownOutcome::Stopped);
        }
        if Instant::now() >= deadline {
            return Err(DaemonError::StillRunning { timeout });
        }
        thread::sleep(launch::POLL);
    }
}

/// Avvia il daemon e attende la prontezza.
///
/// La vista passa per `starting` e, all'esito, diventa ciò che il canale dice:
/// `running` se il daemon ha risposto, altrimenti lo stato osservato — con
/// l'errore restituito al chiamante, che lo mostra accanto allo stato.
pub fn start(monitor: &Monitor, binary: &Path) -> Result<DaemonView, DaemonError> {
    monitor.publish(DaemonView::Starting);
    let outcome = launch::start_detached(binary, START_TIMEOUT).map_err(DaemonError::Launch);
    let settled = monitor.settle();
    outcome.map(|_| settled)
}

/// Chiede l'arresto e attende che l'endpoint sparisca.
pub fn stop(monitor: &Monitor) -> Result<DaemonView, DaemonError> {
    monitor.publish(DaemonView::Stopping);
    let outcome = shutdown(STOP_TIMEOUT);
    let settled = monitor.settle();
    outcome.map(|_| settled)
}

/// Arresta e riavvia: due transizioni complete, con l'arresto che deve
/// riuscire prima che l'avvio cominci.
pub fn restart(monitor: &Monitor, binary: &Path) -> Result<DaemonView, DaemonError> {
    stop(monitor)?;
    start(monitor, binary)
}

/// Elenco dei controller (D14): richiede il daemon in esecuzione.
pub fn list_controllers() -> Result<ControllerListView, DaemonError> {
    let reply = channel::admin_exchange(AdminMessage::ListControllers(ListControllers {}))
        .map_err(DaemonError::Admin)?;
    error::controller_reply(reply, |reply| match reply {
        AdminMessage::ControllerList(list) => Some(ControllerListView::from_list(
            &list,
            totum_daemon::controller_registry::is_local_test,
        )),
        _ => None,
    })
}

/// Revoca un controller (D14): il daemon lo applica subito alle connessioni
/// del canale, e `changed` è falso se la voce era già revocata.
pub fn revoke(controller_id: &str) -> Result<ControllerRevokedView, DaemonError> {
    let reply = channel::admin_exchange(AdminMessage::RevokeController(RevokeController {
        controller_id: controller_id.to_owned(),
    }))
    .map_err(DaemonError::Admin)?;
    error::revoked_view(reply)
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
mod tests {
    use std::time::Duration;

    use super::{POLL, START_TIMEOUT, STOP_TIMEOUT};

    #[test]
    fn the_timeouts_are_those_of_the_specification() {
        assert_eq!(START_TIMEOUT, Duration::from_secs(15));
        assert_eq!(STOP_TIMEOUT, Duration::from_secs(15));
        assert_eq!(POLL, Duration::from_secs(2));
    }
}
