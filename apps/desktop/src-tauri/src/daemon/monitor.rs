//! Osservazione del daemon e azioni su di esso: la vista condivisa fra le
//! finestre, il thread che la tiene aggiornata e i flussi di avvio, arresto,
//! riavvio, elenco e revoca. Da AD-071 anche i permessi e il nome di un
//! telefono, cambiati a caldo dal thread dell'hub: il daemon non si ferma mai.
//!
//! L'applicazione non contiene il daemon: lo guarda dal canale amministrativo
//! e lo governa con i messaggi di D14 e D15. La vista vive in un solo posto —
//! [`Monitor`] — e ogni cambiamento è annunciato una volta sola, a chi ascolta
//! l'evento `daemon-status`; la webview non fa polling.
//!
//! Le funzioni qui sono bloccanti — attendono la prontezza o l'arresto — e
//! girano fuori dal thread dell'interfaccia: i comandi Tauri le chiamano su un
//! thread di lavoro.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use totum_contract::{
    AddProject, AdminMessage, GrantSet, ListControllers, ListLocalProjects, RemoveProject,
    RenameController, RevokeController, SetControllerGrants,
};

use super::channel::{self, Presence, launch};
use super::error::{self, DaemonError};
use super::view::{
    ControllerChangedView, ControllerListView, ControllerRevokedView, DaemonView, ErrorKind,
    LocalProjectsView, ProjectChangedView, reconcile,
};

/// Quanto passa fra due osservazioni del thread.
pub const POLL: Duration = Duration::from_secs(2);

/// Scadenza dell'avvio: quella di `totum daemon start` (D15).
pub const START_TIMEOUT: Duration = launch::TIMEOUT;

/// Quanto attendere che l'endpoint smetta di rispondere dopo `shutdown`: la
/// stessa attesa di `totum daemon stop`.
pub const STOP_TIMEOUT: Duration = Duration::from_secs(15);

/// Chi riceve una vista nuova: quella che se ne va e quella che arriva.
pub type OnChange = Box<dyn Fn(&DaemonView, &DaemonView) + Send + Sync>;

/// Il binario del daemon, cercato quando serve: in produzione la variabile o
/// la cartella dell'eseguibile, nelle prove un percorso fisso.
pub type Binary = dyn Fn() -> Result<PathBuf, DaemonError>;

/// La vista del daemon, condivisa fra il thread di osservazione, i comandi e
/// le finestre.
pub struct Monitor {
    view: Mutex<DaemonView>,
    /// La categoria dell'ultimo avvio fallito (DA6), finché il daemon non
    /// risponde `running`: è l'unico posto dove «il daemon non parte» resta
    /// leggibile dopo che il comando ha restituito l'errore, perché la vista
    /// da sola mostra soltanto ciò che il canale risponde.
    start_failure: Mutex<Option<ErrorKind>>,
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
            start_failure: Mutex::new(None),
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

    /// La categoria dell'ultimo avvio fallito (DA6), `None` se l'ultimo avvio
    /// è riuscito o se il daemon è stato visto in esecuzione da allora.
    pub fn start_failure(&self) -> Option<ErrorKind> {
        *locked(&self.start_failure)
    }

    /// Un avvio non è riuscito: la categoria resta finché il daemon risponde.
    fn start_failed(&self, kind: ErrorKind) {
        *locked(&self.start_failure) = Some(kind);
    }

    /// Il daemon risponde: un avvio fallito prima di ora non dice più nulla.
    fn forget_start_failure(&self) {
        *locked(&self.start_failure) = None;
    }

    /// Sostituisce la vista con quella data, senza passarci per
    /// [`reconcile`]: è il comando che apre una fase transitiva o che ne
    /// pubblica l'esito con un'osservazione fresca. Una vista identica alla
    /// corrente non è un cambiamento e non viene annunciata.
    pub fn publish(&self, next: DaemonView) {
        let mut current = locked(&self.view);
        self.remember(&next);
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
            self.remember(&observed);
            return;
        };
        self.remember(&next);
        let previous = std::mem::replace(&mut *current, next);
        drop(current);
        (self.on_change)(&previous, &observed);
    }

    /// Ciò che una vista dice dell'ultimo avvio: un daemon che risponde
    /// `running` cancella il fallimento ricordato, anche quando l'avvio lo
    /// aveva dichiarato fallito — è diventato pronto dopo la scadenza.
    fn remember(&self, view: &DaemonView) {
        if matches!(view, DaemonView::Running { .. }) {
            self.forget_start_failure();
        }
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

/// Se il daemon risponde in questo momento: la stessa presenza che decide un
/// arresto o una modifica a daemon fermo.
pub fn presence() -> Presence {
    channel::presence()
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
/// l'errore restituito al chiamante, che lo mostra accanto allo stato. Un
/// avvio fallito è ricordato con la sua categoria finché il daemon non
/// risponde `running` (DA6): è ciò che Diagnostics mostra come «il daemon non
/// parte».
pub fn start(monitor: &Monitor, binary: &Path) -> Result<DaemonView, DaemonError> {
    monitor.publish(DaemonView::Starting);
    let outcome = launch::start_detached(binary, START_TIMEOUT).map_err(DaemonError::Launch);
    let settled = monitor.settle();
    if matches!(settled, DaemonView::Running { .. }) {
        // È diventato pronto, magari dopo la scadenza: l'avvio è riuscito.
        monitor.forget_start_failure();
    } else if let Err(error) = &outcome {
        monitor.start_failed(error.kind());
    }
    outcome.map(|_| settled)
}

/// Cerca il binario del daemon e lo avvia: anche il binario mancante è un
/// avvio che non parte, e Diagnostics lo mostra come gli altri (DA6).
pub fn start_with(monitor: &Monitor, binary: &Binary) -> Result<DaemonView, DaemonError> {
    match binary() {
        Ok(binary) => start(monitor, &binary),
        Err(error) => {
            monitor.start_failed(error.kind());
            Err(error)
        }
    }
}

/// Chiede l'arresto e attende che l'endpoint sparisca.
pub fn stop(monitor: &Monitor) -> Result<DaemonView, DaemonError> {
    monitor.publish(DaemonView::Stopping);
    let outcome = shutdown(STOP_TIMEOUT);
    if outcome.is_ok() {
        super::offline::await_released();
    }
    let settled = monitor.settle();
    outcome.map(|_| settled)
}

/// Arresta e riavvia: due transizioni complete, con l'arresto che deve
/// riuscire prima che l'avvio cominci.
pub fn restart(monitor: &Monitor, binary: &Binary) -> Result<DaemonView, DaemonError> {
    stop(monitor)?;
    start_with(monitor, binary)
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

/// Cambia i permessi di un telefono con il daemon in esecuzione (AD-071):
/// l'intero insieme dei grant è riscritto — è ciò che `totum controllers
/// grants` scrive a daemon fermo — dal thread dell'hub, che lo applica subito.
/// La conferma esplicita che un ampliamento richiede è già stata data
/// dall'utente nel foglio. Il daemon non si ferma: se l'hub non riesce ad
/// applicare ciò che il registro ha accettato, il telefono è scollegato e
/// l'errore lo dice — mai un successo con l'hub che la pensa diversamente.
pub fn set_permissions(
    controller_id: &str,
    grants: &GrantSet,
) -> Result<ControllerChangedView, DaemonError> {
    let reply = channel::admin_exchange(AdminMessage::SetControllerGrants(SetControllerGrants {
        controller_id: controller_id.to_owned(),
        grants: grants.clone(),
        confirmed: true,
    }))
    .map_err(DaemonError::Admin)?;
    error::controller_reply(reply, |reply| match reply {
        AdminMessage::ControllerGrantsSet(applied) => Some(ControllerChangedView::from(&applied)),
        _ => None,
    })
}

/// Cambia il nome di un telefono con il daemon in esecuzione (AD-071), come
/// `totum controllers rename` a daemon fermo: `changed` è falso se era già
/// quello.
pub fn rename(controller_id: &str, name: &str) -> Result<ControllerChangedView, DaemonError> {
    let reply = channel::admin_exchange(AdminMessage::RenameController(RenameController {
        controller_id: controller_id.to_owned(),
        name: name.to_owned(),
    }))
    .map_err(DaemonError::Admin)?;
    error::controller_reply(reply, |reply| match reply {
        AdminMessage::ControllerRenamed(renamed) => Some(ControllerChangedView::from(&renamed)),
        _ => None,
    })
}

/// Elenco locale dei progetti consentiti dal daemon in esecuzione (N7): lo
/// stesso che `totum projects` stampa, con i percorsi.
pub fn list_projects() -> Result<LocalProjectsView, DaemonError> {
    let reply = channel::admin_exchange(AdminMessage::ListLocalProjects(ListLocalProjects {}))
        .map_err(DaemonError::Admin)?;
    error::project_reply(reply, |reply| match reply {
        AdminMessage::LocalProjectList(list) => Some(LocalProjectsView::from(&list)),
        _ => None,
    })
}

/// Aggiunge una cartella ai progetti consentiti con il daemon acceso (N7):
/// il thread dell'hub la scrive con la libreria di `totum projects` e ha
/// effetto subito, senza riavvio. La conferma — che aggiungere richiede — è
/// già stata data dall'utente nella webview.
pub fn add_project(path: &str, label: Option<&str>) -> Result<ProjectChangedView, DaemonError> {
    let reply = channel::admin_exchange(AdminMessage::AddProject(AddProject {
        path: path.to_owned(),
        label: label.map(str::to_owned),
        confirmed: true,
    }))
    .map_err(DaemonError::Admin)?;
    error::project_reply(reply, |reply| match reply {
        AdminMessage::ProjectAdded(added) => Some(ProjectChangedView::from(&added)),
        _ => None,
    })
}

/// Toglie una cartella dai progetti consentiti con il daemon acceso (N7), con
/// effetto subito: non richiede conferma, perché toglie capacità.
pub fn remove_project(project_id: &str) -> Result<ProjectChangedView, DaemonError> {
    let reply = channel::admin_exchange(AdminMessage::RemoveProject(RemoveProject {
        project_id: project_id.to_owned(),
    }))
    .map_err(DaemonError::Admin)?;
    error::project_reply(reply, |reply| match reply {
        AdminMessage::ProjectRemoved(removed) => Some(ProjectChangedView::from(&removed)),
        _ => None,
    })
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
