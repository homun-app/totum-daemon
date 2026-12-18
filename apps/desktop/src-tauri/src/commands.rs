//! I comandi Tauri della webview: ciò che le finestre possono chiedere al
//! processo Rust (DA2, DA3).
//!
//! `daemon_status` e `pairing_status` restituiscono l'ultima vista senza
//! toccare il canale; gli altri comandi parlano con il daemon e sono
//! bloccanti — attendono la prontezza, l'arresto o una risposta — quindi girano
//! su un thread di lavoro e non su quello dell'interfaccia. Ogni esito negato è
//! un [`CommandError`] tipizzato: nessun comando va in panic.
//!
//! Il daemon è fermato soltanto da `daemon_stop`, che la finestra Connections
//! chiede dietro la conferma dell'utente. «Quit Totum» — dal menu e dal
//! popover — chiude soltanto l'applicazione e lo lascia acceso: fermarlo deve
//! essere un comando esplicito, perché non accada per sbaglio.
//!
//! La finestra di pairing (D12) vive sugli stessi messaggi del canale: il
//! processo Rust disegna il QR e segue la finestra, la webview ne riceve le viste.

use std::sync::Arc;

use tauri::{AppHandle, State};

use crate::connections;
use crate::daemon::{
    self, CommandError, ControllerListView, ControllerRevokedView, DaemonView, Monitor,
};
use crate::pairing::{self, PairingDecisionView, PairingOpenedView, PairingView, Watcher};

/// Evento con la vista nuova, emesso soltanto quando la vista cambia.
pub const STATUS_EVENT: &str = "daemon-status";

/// L'ultima vista del daemon: una lettura dello stato condiviso.
#[tauri::command]
pub fn daemon_status(monitor: State<'_, Arc<Monitor>>) -> DaemonView {
    monitor.current()
}

/// Avvia il daemon e attende la prontezza (D15).
#[tauri::command]
pub async fn daemon_start(monitor: State<'_, Arc<Monitor>>) -> Result<DaemonView, CommandError> {
    let monitor = monitor.inner().clone();
    on_worker(move || {
        // Il binario si cerca prima di aprire la fase transitiva: se manca,
        // la vista non passa per `starting`.
        let binary = daemon::daemon_binary()?;
        daemon::start(&monitor, &binary).map_err(CommandError::from)
    })
    .await
}

/// Chiede l'arresto ordinato e attende che l'endpoint sparisca (D15). È
/// l'unico comando dell'applicazione che ferma il daemon: la finestra
/// Connections lo invia soltanto dopo la conferma dell'utente.
#[tauri::command]
pub async fn daemon_stop(monitor: State<'_, Arc<Monitor>>) -> Result<DaemonView, CommandError> {
    let monitor = monitor.inner().clone();
    on_worker(move || daemon::stop(&monitor).map_err(CommandError::from)).await
}

/// Arresta e riavvia.
#[tauri::command]
pub async fn daemon_restart(monitor: State<'_, Arc<Monitor>>) -> Result<DaemonView, CommandError> {
    let monitor = monitor.inner().clone();
    on_worker(move || {
        let binary = daemon::daemon_binary()?;
        daemon::restart(&monitor, &binary).map_err(CommandError::from)
    })
    .await
}

/// L'elenco dei controller dal daemon in esecuzione (D14).
#[tauri::command]
pub async fn list_controllers() -> Result<ControllerListView, CommandError> {
    on_worker(|| daemon::list_controllers().map_err(CommandError::from)).await
}

/// Revoca un controller (D14): `changed` è falso se lo era già.
#[tauri::command]
pub async fn revoke_controller(
    controller_id: String,
) -> Result<ControllerRevokedView, CommandError> {
    on_worker(move || daemon::revoke(controller_id.trim()).map_err(CommandError::from)).await
}

/// Apre la finestra Connections dal pulsante del popover.
#[tauri::command]
pub fn open_connections(app: AppHandle) -> Result<(), CommandError> {
    connections::show(&app).map_err(|error| CommandError::internal(error.to_string()))
}

/// «Quit Totum», dal popover come dal menu dell'icona: chiude soltanto
/// l'applicazione. Il daemon non viene toccato e continua a funzionare; si
/// ferma con «Stop daemon» nella finestra Connections oppure con
/// `totum daemon stop`. Chiudere il popover, invece, non chiude niente.
#[tauri::command]
pub fn quit_app(app: AppHandle) {
    app.exit(0);
}

/// Apre la finestra di pairing, dal popover o dall'intestazione di
/// Connections: una sola alla volta. La webview della finestra apre poi il
/// pairing sul daemon.
#[tauri::command]
pub fn open_pairing(app: AppHandle) -> Result<(), CommandError> {
    pairing::window::show(&app).map_err(|error| CommandError::internal(error.to_string()))
}

/// Apre la finestra di pairing sul daemon (D12 P6, P7): il QR come SVG, il
/// codice breve, la scadenza e la porta del canale. Da qui un thread segue la
/// finestra e ne emette i cambiamenti. L'URI del QR non raggiunge la webview.
#[tauri::command]
pub async fn pairing_open(
    watcher: State<'_, Arc<Watcher>>,
) -> Result<PairingOpenedView, CommandError> {
    let watcher = watcher.inner().clone();
    on_worker(move || watcher.open().map_err(CommandError::from)).await
}

/// L'ultima vista della finestra di pairing, anche dopo la sua conclusione:
/// è ciò che la webview rilegge quando la finestra torna visibile.
#[tauri::command]
pub fn pairing_status(watcher: State<'_, Arc<Watcher>>) -> Option<PairingView> {
    watcher.current()
}

/// Consegna la conferma o il rifiuto locale sulla finestra indicata (D12): un
/// `pairingError` del daemon torna tipizzato, col suo motivo.
#[tauri::command]
pub async fn pairing_confirm(
    pairing_id: String,
    accepted: bool,
) -> Result<PairingDecisionView, CommandError> {
    on_worker(move || pairing::confirm(pairing_id.trim(), accepted).map_err(CommandError::from))
        .await
}

/// Chiude la finestra di pairing. In ascolto la finestra del daemon resta
/// aperta fino alla scadenza; durante la conferma chiudere equivale a
/// «Decline».
#[tauri::command]
pub async fn close_pairing(app: AppHandle) -> Result<(), CommandError> {
    on_worker(move || {
        pairing::window::close(&app);
        Ok(())
    })
    .await
}

/// Vero se la finestra di pairing è visibile. La sua webview lo chiede al
/// proprio avvio: l'evento di una finestra mostrata prima che fosse caricata
/// andrebbe perso.
#[tauri::command]
pub fn pairing_window_visible(app: AppHandle) -> bool {
    pairing::window::visible(&app)
}

/// Esegue un lavoro bloccante su un thread di lavoro, lontano dal thread
/// dell'interfaccia.
async fn on_worker<T: Send + 'static>(
    job: impl FnOnce() -> Result<T, CommandError> + Send + 'static,
) -> Result<T, CommandError> {
    tauri::async_runtime::spawn_blocking(job)
        .await
        .unwrap_or_else(|error| {
            Err(CommandError::internal(format!(
                "the task did not complete: {error}"
            )))
        })
}
