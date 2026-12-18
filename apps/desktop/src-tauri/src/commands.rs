//! I comandi Tauri della webview: ciò che le due finestre possono chiedere al
//! processo Rust (DA2).
//!
//! `daemon_status` restituisce l'ultima vista senza toccare il canale; gli
//! altri comandi parlano con il daemon e sono bloccanti — attendono la
//! prontezza, l'arresto o una risposta — quindi girano su un thread di lavoro
//! e non su quello dell'interfaccia. Ogni esito negato è un [`CommandError`]
//! tipizzato: nessun comando va in panic.
//!
//! Il daemon è fermato soltanto da `daemon_stop`, che la finestra Connections
//! chiede dietro la conferma dell'utente. «Quit Totum» — dal menu e dal
//! popover — chiude soltanto l'applicazione e lo lascia acceso: fermarlo deve
//! essere un comando esplicito, perché non accada per sbaglio.

use std::sync::Arc;

use tauri::{AppHandle, State};

use crate::connections;
use crate::daemon::{
    self, CommandError, ControllerListView, ControllerRevokedView, DaemonView, Monitor,
};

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
