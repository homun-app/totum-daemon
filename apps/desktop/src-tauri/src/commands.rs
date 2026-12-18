//! I comandi Tauri della webview: ciò che le finestre possono chiedere al
//! processo Rust (DA2, DA3, DA4).
//!
//! `daemon_status`, `pairing_status` e `settings_get` restituiscono l'ultima
//! vista senza toccare il canale; gli altri comandi parlano con il daemon e
//! sono bloccanti — attendono la prontezza, l'arresto o una risposta — quindi
//! girano su un thread di lavoro e non su quello dell'interfaccia. Ogni esito
//! negato è un [`CommandError`] tipizzato: nessun comando va in panic.
//!
//! Il daemon è fermato soltanto da `daemon_stop`, che la finestra Connections
//! chiede dietro la conferma dell'utente, e dai cambiamenti che richiedono il
//! lock della radice — l'ascolto del canale e l'azzeramento dell'identità — che
//! lo fermano e lo riavviscono se era in esecuzione. «Quit Totum» — dal menu e
//! dal popover — chiude soltanto l'applicazione e lo lascia acceso: fermarlo
//! deve essere un comando esplicito, perché non accada per sbaglio.
//!
//! La finestra di pairing (D12) vive sugli stessi messaggi del canale: il
//! processo Rust disegna il QR e segue la finestra, la webview ne riceve le viste.
//!
//! Le preferenze dell'applicazione (DA4) sono lette e scritte da `settings_get`
//! e `settings_set`: un cambiamento è annunciato a tutte le finestre con
//! l'evento [`SETTINGS_EVENT`] e cambia subito anche il menu e i titoli.
//!
//! Gli agenti (DA4b) hanno tre comandi: `agents_scan` dice dove sono gli
//! strumenti e che cosa cambierebbe, `agents_connect` e `agents_disconnect`
//! eseguono i flussi — il plugin di Claude Code, poi la voce in
//! `adapters.json` con lo schema di DA4. Anche qui la conferma è già stata
//! data dall'utente nella webview.

use std::path::Path;
use std::sync::Arc;

use tauri::{AppHandle, Manager, State};

use crate::agents::{self, Agent, AgentsView, Places};
use crate::connections;
use crate::daemon::{
    self, ChannelConfigView, CommandError, ControllerListView, ControllerRevokedView, DaemonError,
    DaemonView, Monitor, ResetView,
};
use crate::pairing::{self, PairingDecisionView, PairingOpenedView, PairingView, Watcher};
use crate::settings::{SettingsPatch, SettingsView, Store};

/// Evento con la vista nuova, emesso soltanto quando la vista cambia.
pub const STATUS_EVENT: &str = "daemon-status";

/// Evento con le preferenze nuove, emesso a ogni cambiamento.
pub const SETTINGS_EVENT: &str = "settings-changed";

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

/// Porta la finestra Connections alla pagina data (DA4), dalla barra laterale
/// come dal popover: è lo stesso percorso della voce «Settings…» del menu,
/// così il titolo nativo e la pagina si cambiano insieme.
#[tauri::command]
pub fn show_page(app: AppHandle, page: String) -> Result<(), CommandError> {
    let page = connections::Page::parse(&page)
        .ok_or_else(|| CommandError::internal(format!("pagina sconosciuta: {page}")))?;
    connections::show_page(&app, page).map_err(|error| CommandError::internal(error.to_string()))
}

/// La pagina corrente della finestra Connections: la webview la chiede al
/// proprio avvio.
#[tauri::command]
pub fn current_page(app: AppHandle) -> &'static str {
    match connections::current_page(&app) {
        connections::Page::Connections => "connections",
        connections::Page::Agents => "agents",
        connections::Page::Settings => "settings",
    }
}

/// Le preferenze dell'applicazione, con la lingua davvero in uso.
#[tauri::command]
pub fn settings_get(store: State<'_, Arc<Store>>) -> SettingsView {
    store.view()
}

/// Sostituisce le preferenze dell'applicazione (DA4): il documento è scritto
/// prima, e soltanto se la scrittura riesce le preferenze cambiano e sono
/// annunciate a tutte le finestre, al menu e ai titoli.
#[tauri::command]
pub async fn settings_set(
    app: AppHandle,
    store: State<'_, Arc<Store>>,
    patch: SettingsPatch,
) -> Result<SettingsView, CommandError> {
    let store = store.inner().clone();
    on_worker(move || {
        let settings = patch.into_settings();
        settings
            .save(store.path())
            .map_err(|error| CommandError::internal(error.to_string()))?;
        let view = store.replace(settings);
        crate::settings_changed(&app, &view);
        Ok(view)
    })
    .await
}

/// La configurazione dell'ascolto del canale, in sola lettura e senza lock:
/// ciò che la pagina delle impostazioni mostra sull'interruttore, anche a
/// daemon fermo.
#[tauri::command]
pub async fn channel_config() -> Result<ChannelConfigView, CommandError> {
    on_worker(|| daemon::channel_config().map_err(CommandError::from)).await
}

/// Accende o spegne l'ascolto del canale del controller (DA4): ferma il daemon
/// se è in esecuzione, scrive `channel.json` come `totum channel enable` e
/// `totum channel disable`, e lo riavvia se era in esecuzione. La conferma è
/// già stata data dall'utente nella webview.
#[tauri::command]
pub async fn set_channel(
    monitor: State<'_, Arc<Monitor>>,
    enabled: bool,
) -> Result<DaemonView, CommandError> {
    let monitor = monitor.inner().clone();
    on_worker(move || {
        daemon::set_channel(&monitor, daemon::daemon_binary, enabled).map_err(CommandError::from)
    })
    .await
}

/// Azzera l'identità di questo computer (DA4, D11): ferma il daemon se è in
/// esecuzione, chiama la stessa funzione di `totum identity reset --confirm` e
/// lo riavvia se era in esecuzione. La conferma scritta è già stata data
/// dall'utente nella webview.
#[tauri::command]
pub async fn reset_identity(monitor: State<'_, Arc<Monitor>>) -> Result<ResetView, CommandError> {
    let monitor = monitor.inner().clone();
    on_worker(move || {
        daemon::reset_identity(&monitor, daemon::daemon_binary).map_err(CommandError::from)
    })
    .await
}

/// «Quit Totum», dal popover come dal menu dell'icona: chiude soltanto
/// l'applicazione. Il daemon non viene toccato e continua a funzionare; si
/// ferma con «Stop daemon» nella finestra Connections oppure con
/// `totum daemon stop`. Chiudere il popover, invece, non chiude niente.
#[tauri::command]
pub fn quit_app(app: AppHandle) {
    app.exit(0);
}

/// Le cartelle e l'ambiente con cui l'applicazione cerca gli strumenti degli
/// agenti (DA4b): quelli del processo, letti sul thread dell'interfaccia
/// prima di passare al lavoro.
fn places(app: &AppHandle) -> Result<Places, CommandError> {
    Ok(Places {
        home: app
            .path()
            .home_dir()
            .map_err(|error| CommandError::internal(error.to_string()))?,
        data: app.path().app_data_dir().ok(),
        state_root: totum_daemon::platform::state_root().map_err(DaemonError::Platform)?,
        applications: Path::new(agents::SYSTEM_APPLICATIONS).to_path_buf(),
        system_directories: agents::SYSTEM_DIRECTORIES
            .iter()
            .map(|directory| Path::new(directory).to_path_buf())
            .collect(),
        path: std::env::var_os("PATH"),
        adapters_variable: std::env::var_os(agents::ADAPTERS_VARIABLE),
        executable_directory: std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(Path::to_path_buf)),
    })
}

/// Le righe degli agenti (DA4b): dove sono gli strumenti su questo computer,
/// se questa build può collegarli e che cosa cambierebbe, per collegarli e
/// per scollegarli.
#[tauri::command]
pub async fn agents_scan(app: AppHandle) -> Result<AgentsView, CommandError> {
    let places = places(&app)?;
    on_worker(move || agents::scan(&places).map_err(CommandError::from)).await
}

/// Collega un agente (DA4b): per Claude Code installa il plugin con i comandi
/// ufficiali, poi scrive la voce in `adapters.json` come `totum agents
/// enable --confirm` — il daemon è fermato se è in esecuzione e riavviato.
/// L'errore di un passo dice quale è stato. La conferma è già stata data
/// dall'utente nella webview.
#[tauri::command]
pub async fn agents_connect(
    app: AppHandle,
    monitor: State<'_, Arc<Monitor>>,
    agent: Agent,
) -> Result<DaemonView, CommandError> {
    let monitor = monitor.inner().clone();
    let places = places(&app)?;
    on_worker(move || {
        agents::connect(&monitor, &places, agent, daemon::daemon_binary).map_err(CommandError::from)
    })
    .await
}

/// Scollega un agente (DA4b): per Claude Code toglie il plugin con i comandi
/// ufficiali, poi toglie la voce da `adapters.json` come `totum agents
/// disable`. La conferma è già stata data dall'utente nella webview.
#[tauri::command]
pub async fn agents_disconnect(
    app: AppHandle,
    monitor: State<'_, Arc<Monitor>>,
    agent: Agent,
) -> Result<DaemonView, CommandError> {
    let monitor = monitor.inner().clone();
    let places = places(&app)?;
    on_worker(move || {
        agents::disconnect(&monitor, &places, agent, daemon::daemon_binary)
            .map_err(CommandError::from)
    })
    .await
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
