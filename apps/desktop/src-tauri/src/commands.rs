//! I comandi Tauri della webview: ciò che le finestre possono chiedere al
//! processo Rust (DA2, DA3, DA4, DA4b, DA5, DA6, DA7e).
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
//!
//! Il primo avvio (DA5) ha l'avvio al login — `autostart_status` legge le due
//! registrazioni dal sistema, `autostart_set` le accende o le spegne —, il
//! permesso delle notifiche e i due comandi che chiudono o riaprono il
//! benvenuto: `onboarding_finish` e `show_welcome` sono gli unici a cambiare
//! `onboarding`, e lo fanno scrivendo il documento prima. Da DA7e, su macOS in
//! pacchetto, `autostart_set` passa il monitor all'interruttore — registrare
//! l'agente avvia il daemon e toglierlo lo termina, così un daemon che
//! risponde è fermato prima in modo ordinato — e il permesso delle notifiche
//! è quello vero del centro notifiche di Apple, con `open_notification_settings`
//! che apre il suo pannello in Impostazioni di Sistema.
//!
//! La diagnostica e la disinstallazione (DA6) hanno `diagnostics_view` e
//! `diagnostics_log`, che leggono i controlli e il log; `copy_text`, che porta
//! agli appunti il riassunto composto dalla webview; `export_report`, che
//! rilegge tutto, chiede dove salvare e scrive il file; `uninstall_plan` e
//! `uninstall_run`, che eseguono i passi annunciandoli con l'evento
//! `uninstall-progress`; `reveal_in_finder`, che mostra il pacchetto di Totum
//! nel Finder. Nessuno di questi prende un percorso dalla webview: il report
//! ha il solo nome del file, e il nome è quello dell'applicazione con la data.
//!
//! La pagina «What's new» (DA7c) ha due comandi: `whats_new_view`, che legge
//! le note di rilascio dalle risorse del pacchetto nella lingua dell'interfaccia
//! e ne dà la vista tipizzata — il file non raggiunge la webview —, e
//! `whats_new_seen`, che segna la versione in esecuzione come vista. Per
//! «Connect…» riusa `agents_connect` e il suo foglio: la pagina non ha altri
//! permessi.
//!
//! Il popover (AD-069) ha `popover_fit`: la webview misura la sua scheda — è
//! alta quanto il contenuto — e il processo porta la finestra a quell'altezza,
//! entro lo schermo. L'altezza non è un dato dell'utente: fuori misura non
//! cambia nulla.

//! Gli aggiornamenti (DA7d) hanno quattro comandi: `update_status`, che dà
//! l'ultima vista; `update_check`, `update_download` e `update_install`, che
//! parlano col plugin di Tauri su un thread di lavoro e restituiscono la vista
//! che ne segue. Un fallimento è già nella vista — la categoria e la frase —,
//! quindi i comandi la restituiscono anziché rifiutare: rifiutano soltanto se
//! il lavoro non è potuto partire. `update_install` ferma il daemon con il
//! percorso di «Stop daemon» e lo riporta acceso se l'installazione fallisce;
//! se riesce, l'applicazione riavvia.

use std::sync::Arc;

use std::path::{Path, PathBuf};

use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_clipboard_manager::ClipboardExt;

use crate::agents::{self, Agent, AgentsView, Places};
use crate::autostart::{self, AutostartView};
use crate::cli_tool;
use crate::connections;
use crate::daemon::{
    self, ChannelConfigView, CommandError, ControllerChangedView, ControllerListView,
    ControllerRevokedView, DaemonError, DaemonView, ErrorKind, Monitor, ResetView,
};
use crate::diagnostics::{self, DiagnosticsView, LogFilter, LogView};
use crate::notifications::{self, Permission};
use crate::pairing::{self, PairingDecisionView, PairingOpenedView, PairingView, Watcher};
use crate::permissions::PermissionChoice;
use crate::popover;
use crate::projects::{self, PickedView, ProjectsView};
use crate::release_notes::{self, ReleaseNotes, WhatsNewView};
use crate::settings::{Onboarding, SettingsPatch, SettingsView, Store};
use crate::uninstall::{self, Choices, Plan, Progress, UninstallStep};
use crate::updater::{self, Live, Origin, UpdateView};
use crate::welcome;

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
        // la vista non passa per `starting` — e Diagnostics ricorda che
        // l'avvio non è partito.
        daemon::start_with(&monitor, &daemon::daemon_binary).map_err(CommandError::from)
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
    on_worker(move || daemon::restart(&monitor, &daemon::daemon_binary).map_err(CommandError::from))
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
        connections::Page::Projects => "projects",
        connections::Page::WhatsNew => "whatsNew",
        connections::Page::Diagnostics => "diagnostics",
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
        // Il primo avvio e ciò che «What's new» ricorda non sono delle
        // preferenze che la webview cambia: restano quelli che sono.
        let before = store.current();
        let settings = patch.into_settings(&before);
        settings
            .save(store.path())
            .map_err(|error| CommandError::internal(error.to_string()))?;
        let view = store.replace(settings);
        crate::settings_changed(&app, &view);
        // DA7d: il canale nuovo si controlla subito, e accendere il download
        // automatico scarica ciò che era già stato trovato.
        follow_update_preferences(&app, &before, &view);
        Ok(view)
    })
    .await
}

/// DA7d: le preferenze sugli aggiornamenti cambiate fanno seguire un
/// controllo — il canale è un altro — o un download — quello automatico acceso
/// mentre un aggiornamento aspettava. Il lavoro va a un thread suo: il
/// cambiamento della preferenza non aspetta la rete.
fn follow_update_preferences(
    app: &AppHandle,
    before: &crate::settings::Settings,
    after: &SettingsView,
) {
    let Some(controller) = app.try_state::<Arc<Live>>() else {
        return;
    };
    let controller = Arc::clone(controller.inner());
    if after.updates.channel != before.updates.channel {
        tauri::async_runtime::spawn_blocking(move || {
            settled(controller.check(Origin::Manual, crate::now_ms()));
        });
    } else if after.updates.auto_download
        && !before.updates.auto_download
        && matches!(controller.current(), UpdateView::Available { .. })
    {
        tauri::async_runtime::spawn_blocking(move || settled(controller.download()));
    }
}

/// Un fallimento degli aggiornamenti è già nella vista, con la sua categoria:
/// qui resta lo standard error.
fn settled(result: Result<UpdateView, updater::Error>) {
    if let Err(error) = result {
        eprintln!("totum-desktop: updates: {error}");
    }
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

/// Lo stato dell'avvio al login (DA5), letto ora dal sistema: le due
/// registrazioni — il daemon e l'applicazione — e come le mostra l'interruttore.
#[tauri::command]
pub async fn autostart_status() -> Result<AutostartView, CommandError> {
    on_worker(|| Ok(autostart::Autostart::current(daemon::daemon_binary)?.status())).await
}

/// Accende o spegne l'avvio al login (DA5, DA7e). Accendere registra il
/// daemon — con le primitive della libreria di `totum autostart`, o su macOS in
/// pacchetto con l'agente di `SMAppService` — e l'applicazione con il
/// meccanismo del sistema, rifacendo ciò che manca; spegnere toglie entrambe.
/// Altrove l'interruttore non tocca il daemon in esecuzione; su macOS in
/// pacchetto sì, perché registrare l'agente lo avvia subito e toglierlo lo
/// termina: se risponde, è fermato prima in modo ordinato, se non si ferma la
/// registrazione resta com'era, e se il cambio non riesce il daemon torna
/// com'era. Al ritorno lo stato riletto; un errore è tipizzato, mai un codice
/// grezzo.
#[tauri::command]
pub async fn autostart_set(
    monitor: State<'_, Arc<Monitor>>,
    enabled: bool,
) -> Result<AutostartView, CommandError> {
    let monitor = monitor.inner().clone();
    on_worker(move || {
        // Il daemon di questo processo per le registrazioni dell'avvio al
        // login (DA7e): l'occupazione è la presenza dell'endpoint — un daemon
        // che tiene ancora l'endpoint è da fermare —, l'arresto è quello di
        // «Stop daemon» e l'avvio quello di DA2.
        let binary = daemon::daemon_binary;
        let mut daemon = autostart::ProcessDaemon {
            monitor: &monitor,
            binary: &binary,
        };
        let autostart = autostart::Autostart::current(daemon::daemon_binary)?;
        autostart
            .set(enabled, &mut daemon)
            .map_err(DaemonError::Autostart)?;
        Ok(autostart.status())
    })
    .await
}

/// Apre gli elementi di accesso nelle impostazioni di sistema (DA5): su macOS
/// è dove l'utente riaccende Totum dopo averlo spento da lì.
#[tauri::command]
pub fn autostart_open_login_items() -> Result<(), CommandError> {
    autostart::open_login_items()
        .map_err(DaemonError::Autostart)
        .map_err(CommandError::from)
}

/// Il permesso delle notifiche (DA5, DA7e): su macOS in pacchetto quello vero
/// del centro notifiche, altrove come lo riporta il plugin. Su un thread di
/// lavoro: il centro notifiche risponde con un completion handler, che si
/// attende.
#[tauri::command]
pub async fn notification_permission(app: AppHandle) -> Result<Permission, CommandError> {
    on_worker(move || notifications::permission(&app).map_err(CommandError::internal)).await
}

/// Chiede il permesso delle notifiche (DA5, DA7e) e riporta lo stato che ne
/// segue: su macOS in pacchetto è la vera domanda di sistema, e attende la
/// risposta dell'utente — su un thread di lavoro, mai su quello
/// dell'interfaccia.
#[tauri::command]
pub async fn notification_request(app: AppHandle) -> Result<Permission, CommandError> {
    on_worker(move || notifications::request_permission(&app).map_err(CommandError::internal)).await
}

/// «Open System Settings» (DA7e): apre il pannello delle notifiche in
/// Impostazioni di Sistema, come «Show in Finder» apre il Finder. Altrove non
/// c'è nulla da aprire e non accade nulla.
#[tauri::command]
pub async fn open_notification_settings() -> Result<(), CommandError> {
    on_worker(|| notifications::open_system_settings().map_err(CommandError::internal)).await
}

/// Il primo avvio è concluso (DA5): «Skip for now», il telefono associato
/// oppure, con `close` falso, il computer configurato al passo 2. Il benvenuto
/// non si apre più all'avvio; con `close` la finestra si chiude, altrimenti
/// resta sul passo del telefono, che si può sempre riaprire da «Pair a phone».
#[tauri::command]
pub async fn onboarding_finish(
    app: AppHandle,
    store: State<'_, Arc<Store>>,
    close: Option<bool>,
) -> Result<(), CommandError> {
    let store = store.inner().clone();
    on_worker(move || {
        change_onboarding(&app, &store, Onboarding::Done)?;
        if close.unwrap_or(true) {
            welcome::close(&app);
        }
        Ok(())
    })
    .await
}

/// «Show the welcome again» (DA5): rimette il primo avvio in attesa e apre la
/// finestra dal suo primo passo.
#[tauri::command]
pub async fn show_welcome(
    app: AppHandle,
    store: State<'_, Arc<Store>>,
) -> Result<(), CommandError> {
    let store = store.inner().clone();
    on_worker(move || {
        change_onboarding(&app, &store, Onboarding::Pending)?;
        welcome::show(&app).map_err(|error| CommandError::internal(error.to_string()))
    })
    .await
}

/// Scrive lo stato del primo avvio nel documento e, se riesce, lo cambia e lo
/// annuncia a tutte le finestre: è l'unico modo per cambiare `onboarding`.
fn change_onboarding(
    app: &AppHandle,
    store: &Store,
    onboarding: Onboarding,
) -> Result<SettingsView, CommandError> {
    let view = store
        .set_onboarding(onboarding)
        .map_err(|error| CommandError::internal(error.to_string()))?;
    crate::settings_changed(app, &view);
    Ok(view)
}

/// La webview del popover ha misurato la sua scheda (AD-069): la finestra
/// prende l'altezza del contenuto, entro lo schermo, e un'apertura che aspettava
/// la misura si conclude mostrando il popover.
#[tauri::command]
pub fn popover_fit(app: AppHandle, height: f64) -> Result<(), CommandError> {
    popover::measured(&app, height).map_err(|error| CommandError::internal(error.to_string()))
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
pub(crate) fn places(app: &AppHandle) -> Result<Places, CommandError> {
    Ok(Places::environment(
        app.path()
            .home_dir()
            .map_err(|error| CommandError::internal(error.to_string()))?,
        app.path().app_data_dir().ok(),
        totum_daemon::platform::state_root().map_err(DaemonError::Platform)?,
    ))
}

/// Le righe degli agenti (DA4b): dove sono gli strumenti su questo computer,
/// se questa build può collegarli e che cosa cambierebbe, per collegarli e
/// per scollegarli.
#[tauri::command]
pub async fn agents_scan(
    app: AppHandle,
    store: State<'_, Arc<Store>>,
) -> Result<AgentsView, CommandError> {
    let places = places(&app)?;
    // DA7d: la riga di Claude Code dice di che versione è la copia dell'hook.
    let hook_version = store.current().hook_version;
    on_worker(move || agents::scan(&places, hook_version.as_deref()).map_err(CommandError::from))
        .await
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
    store: State<'_, Arc<Store>>,
    agent: Agent,
) -> Result<DaemonView, CommandError> {
    let monitor = monitor.inner().clone();
    let places = places(&app)?;
    let store = store.inner().clone();
    on_worker(move || {
        let view = agents::connect(&monitor, &places, agent, daemon::daemon_binary)
            .map_err(CommandError::from)?;
        // DA7d: la copia dell'hook è di questa versione, da ora.
        if agent == Agent::ClaudeCode
            && let Err(error) = store.set_hook_version(crate::VERSION)
        {
            eprintln!(
                "totum-desktop: la versione della copia dell'hook non è scritta: {}",
                crate::io_detail(&error)
            );
        }
        Ok(view)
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

/// L'elenco dei progetti consentiti (N6, AD-059), letto senza lock e senza
/// creare nulla: etichetta, percorso — che resta nell'applicazione — e gli
/// agenti che da quella cartella non possono partire. Con il daemon in
/// esecuzione viene da lui (N7).
#[tauri::command]
pub async fn projects_list() -> Result<ProjectsView, CommandError> {
    on_worker(|| projects::list().map_err(CommandError::from)).await
}

/// Apre il selettore di cartelle di sistema (N6), dalla finestra Connections,
/// e risolve la scelta con la libreria di `totum projects`: `None` se
/// l'utente ha chiuso la finestra. La conferma viene dopo, nella webview.
#[tauri::command]
pub async fn projects_pick_folder(app: AppHandle) -> Result<Option<PickedView>, CommandError> {
    on_worker(move || {
        let window =
            connections::find(&app).map_err(|error| CommandError::internal(error.to_string()))?;
        projects::pick_folder(&app, &window).map_err(CommandError::from)
    })
    .await
}

/// Aggiunge una cartella ai progetti consentiti come `totum projects add
/// --confirm` (N6): con il daemon in esecuzione la voce è scritta da lui sul
/// canale amministrativo, con effetto subito (N7); da fermo è scritta sotto
/// lock e vale dal prossimo avvio. La conferma è già stata data dall'utente
/// nella webview.
#[tauri::command]
pub async fn projects_add(
    monitor: State<'_, Arc<Monitor>>,
    path: String,
) -> Result<DaemonView, CommandError> {
    let monitor = monitor.inner().clone();
    on_worker(move || {
        projects::add(&monitor, &path, daemon::daemon_binary).map_err(CommandError::from)
    })
    .await
}

/// Toglie una cartella dai progetti consentiti come `totum projects remove`
/// (N6): non richiede conferma. Con il daemon in esecuzione la voce è tolta
/// da lui sul canale amministrativo, con effetto subito (N7); da fermo è
/// scritta sotto lock e vale dal prossimo avvio.
#[tauri::command]
pub async fn projects_remove(
    monitor: State<'_, Arc<Monitor>>,
    project_id: String,
) -> Result<DaemonView, CommandError> {
    let monitor = monitor.inner().clone();
    on_worker(move || {
        projects::remove(&monitor, project_id.trim(), daemon::daemon_binary)
            .map_err(CommandError::from)
    })
    .await
}

/// Cambia i permessi di un telefono (AD-071) — «Edit permissions» di
/// Connections — con lo stesso controllo del foglio di pairing: l'intero
/// insieme dei grant è riscritto e il thread dell'hub lo applica subito, a
/// daemon acceso. Il daemon non si ferma mai; un ampliamento esige la conferma
/// esplicita, che l'utente ha dato nel foglio.
#[tauri::command]
pub async fn set_controller_permissions(
    controller_id: String,
    choice: PermissionChoice,
) -> Result<ControllerChangedView, CommandError> {
    on_worker(move || {
        daemon::set_permissions(controller_id.trim(), &choice.grants()).map_err(CommandError::from)
    })
    .await
}

/// Cambia il nome di un telefono (AD-071): «Rename» dalla tabella di
/// Connections, a daemon acceso. Il nome resta quello dichiarato dal telefono
/// finché l'utente non lo cambia.
#[tauri::command]
pub async fn rename_controller(
    controller_id: String,
    name: String,
) -> Result<ControllerChangedView, CommandError> {
    on_worker(move || daemon::rename(controller_id.trim(), name.trim()).map_err(CommandError::from))
        .await
}

/// Lo stato del collegamento a `totum` nella cartella dell'account: una
/// lettura breve del file system, che non smuove nulla. È un'azione facoltativa
/// di Settings — non serve per usare Totum.
#[tauri::command]
pub fn cli_tool_status(app: AppHandle) -> Result<cli_tool::CliToolView, CommandError> {
    let directory = executable_directory();
    Ok(cli_tool::status(&home(&app)?, directory.as_deref()))
}

/// «Install command line tool»: crea `~/.local/bin/totum` verso il `totum` del
/// pacchetto, senza privilegi d'amministratore; un rifiuto — c'è altro al
/// posto del collegamento — lo dice con la sua categoria.
#[tauri::command]
pub async fn cli_tool_install(app: AppHandle) -> Result<cli_tool::CliToolView, CommandError> {
    let home = home(&app)?;
    let directory = executable_directory();
    on_worker(move || {
        cli_tool::install(&home, directory.as_deref()).map_err(|reason| {
            // C'è altro al posto del collegamento: lo dice con la sua
            // categoria e col percorso, che è dell'utente.
            match reason {
                cli_tool::Reason::Occupied => CommandError::new(
                    ErrorKind::CliToolOccupied,
                    cli_tool::link_path(&home).display().to_string(),
                ),
                other => CommandError::internal(format!("cli: {other:?}")),
            }
        })
    })
    .await
}

/// La cartella della casa dell'account, dalle regole di Tauri.
fn home(app: &AppHandle) -> Result<PathBuf, CommandError> {
    app.path()
        .home_dir()
        .map_err(|error| CommandError::internal(error.to_string()))
}

/// La cartella dell'eseguibile dell'applicazione, dove DA2 cerca i binari
/// accanto all'app: `None` se non si legge.
fn executable_directory() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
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

/// Consegna la conferma o il rifiuto locale sulla finestra indicata (D12),
/// coi permessi con cui l'associazione nasce (AD-071). La scelta è la
/// conferma esplicita dell'ampliamento (ADR-035): con `accepted` è obbligatoria
/// — il daemon non ne inventa una — e col rifiuto non si guarda. Un
/// `pairingError` del daemon torna tipizzato, col suo motivo.
#[tauri::command]
pub async fn pairing_confirm(
    pairing_id: String,
    accepted: bool,
    choice: Option<PermissionChoice>,
) -> Result<PairingDecisionView, CommandError> {
    let choice = match choice {
        Some(choice) => choice,
        None if !accepted => PermissionChoice::NONE,
        None => {
            return Err(CommandError::new(
                ErrorKind::ConfirmationRequired,
                "the permissions are required to accept the pairing".to_owned(),
            ));
        }
    };
    on_worker(move || {
        pairing::confirm(pairing_id.trim(), accepted, choice).map_err(CommandError::from)
    })
    .await
}

/// Annulla dal computer la finestra di pairing che il daemon tiene e ne apre
/// una nuova (AD-070): la via d'uscita da «una finestra di pairing è già
/// aperta» quando non è quella che questa applicazione segue.
#[tauri::command]
pub async fn pairing_replace(
    watcher: State<'_, Arc<Watcher>>,
) -> Result<PairingOpenedView, CommandError> {
    let watcher = watcher.inner().clone();
    on_worker(move || watcher.replace().map_err(CommandError::from)).await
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

/// La diagnostica letta ora (DA6): i controlli, il problema in evidenza, gli
/// adapter, se il log si può leggere e l'arresto inatteso. Le letture sono
/// bloccanti — il log, a daemon fermo, si legge sotto lock — e girano fuori
/// dal thread dell'interfaccia.
#[tauri::command]
pub async fn diagnostics_view(
    monitor: State<'_, Arc<Monitor>>,
) -> Result<DiagnosticsView, CommandError> {
    let monitor = monitor.inner().clone();
    on_worker(move || Ok(diagnostics::collect(&monitor).view)).await
}

/// La tabella del log col filtro dato (DA6): dal daemon se risponde, altrimenti
/// dalla radice. Un log che non si può leggere è una tabella vuota che lo dice.
#[tauri::command]
pub async fn diagnostics_log(filter: LogFilter) -> LogView {
    on_worker(move || Ok(diagnostics::table(filter)))
        .await
        .unwrap_or_else(|_| LogView::unavailable())
}

/// Il più lungo riassunto che ha senso copiare: oltre, non è il riassunto
/// dell'applicazione.
const MAX_SUMMARY_BYTES: usize = 64 * 1024;

/// «Copy summary» (DA6): porta agli appunti il riassunto che la webview ha
/// composto nella lingua dell'interfaccia. Il processo lo copia e basta: è
/// la webview a sapere che cosa dice.
#[tauri::command]
pub fn copy_text(app: AppHandle, text: String) -> Result<(), CommandError> {
    if text.is_empty() || text.len() > MAX_SUMMARY_BYTES {
        return Err(CommandError::internal("the summary is empty or too long"));
    }
    app.clipboard()
        .write_text(text)
        .map_err(|error| CommandError::internal(error.to_string()))
}

/// «Export report…» (DA6): rilegge tutto, compone il report, chiede dove
/// salvarlo con la finestra di sistema — dalla finestra Connections — e scrive
/// il file. Falso se l'utente ha chiuso la finestra. Dalla webview arriva il
/// solo nome del file, che deve essere quello dell'applicazione con la data.
#[tauri::command]
pub async fn export_report(app: AppHandle, file_name: String) -> Result<bool, CommandError> {
    let monitor = app.state::<Arc<Monitor>>().inner().clone();
    on_worker(move || {
        if !diagnostics::accepted(&file_name) {
            return Err(CommandError::internal("unexpected report file name"));
        }
        let report = diagnostics::collect(&monitor).report();
        let window =
            connections::find(&app).map_err(|error| CommandError::internal(error.to_string()))?;
        diagnostics::export(&app, &window, &file_name, &report).map_err(CommandError::internal)
    })
    .await
}

/// Il piano della disinstallazione (DA6), prima del foglio: quanti telefoni
/// sono associati, dal registro su disco, e come si tolgono i file del
/// programma su questo sistema.
#[tauri::command]
pub async fn uninstall_plan() -> Plan {
    on_worker(move || Ok(uninstall::Plan::read()))
        .await
        .unwrap_or(Plan {
            phones: None,
            program_removal: uninstall::program_removal(),
        })
}

/// Esegue la disinstallazione (DA6) con le scelte del foglio, dal passo `from`
/// — dopo un fallimento, quello da ripetere — o dal primo. Ogni passo è
/// annunciato alla finestra con l'evento `uninstall-progress` appena cambia
/// stato; al ritorno l'avanzamento completo. Le cartelle sono quelle del
/// processo, mai della webview.
#[tauri::command]
pub async fn uninstall_run(
    app: AppHandle,
    monitor: State<'_, Arc<Monitor>>,
    choices: Choices,
    from: Option<UninstallStep>,
) -> Result<Progress, CommandError> {
    let monitor = monitor.inner().clone();
    let settings = app.state::<Arc<Store>>().path().to_path_buf();
    let places = places(&app)?;
    on_worker(move || {
        let binary = daemon::daemon_binary;
        let mut removal = uninstall::Removal {
            monitor: &monitor,
            places: &places,
            binary: &binary,
            settings: &settings,
        };
        let handle = app.clone();
        Ok(uninstall::run(choices, from, &mut removal, move |step| {
            if let Err(error) = handle.emit(uninstall::PROGRESS_EVENT, step) {
                eprintln!("totum-desktop: {error}");
            }
        }))
    })
    .await
}

/// «Show in Finder» (DA6): rivela il pacchetto di Totum. Su macOS soltanto;
/// altrove non c'è nulla da rivelare e non accade nulla.
#[tauri::command]
pub async fn reveal_in_finder() -> Result<(), CommandError> {
    on_worker(|| uninstall::reveal().map_err(CommandError::from)).await
}

/// La pagina «What's new» (DA7c): le note della versione installata e delle
/// precedenti, lette dalle risorse del pacchetto nella lingua dell'interfaccia,
/// e le novità contate dalla versione vista la volta prima. Le note che non
/// si leggono non sono un errore del comando: la vista lo dice alla pagina.
#[tauri::command]
pub async fn whats_new_view(
    app: AppHandle,
    store: State<'_, Arc<Store>>,
) -> Result<WhatsNewView, CommandError> {
    let store = store.inner().clone();
    on_worker(move || {
        let current = store.current();
        let language = store.view().effective_language;
        let notes = release_notes_of(&app, &language);
        Ok(release_notes::view(
            notes.as_ref(),
            crate::VERSION,
            current.known_version.as_deref(),
            current.installed_at_ms,
        ))
    })
    .await
}

/// La pagina «What's new» è stata aperta (DA7c): la versione in esecuzione
/// diventa quella nota, il puntino della barra laterale sparisce in ogni
/// finestra, e le preferenze sono annunciate come per ogni loro cambiamento.
#[tauri::command]
pub async fn whats_new_seen(
    app: AppHandle,
    store: State<'_, Arc<Store>>,
) -> Result<(), CommandError> {
    let store = store.inner().clone();
    on_worker(move || {
        let changed = store
            .set_known_version(crate::VERSION)
            .map_err(|error| CommandError::internal(crate::io_detail(&error)))?;
        if let Some(view) = changed {
            crate::settings_changed(&app, &view);
        }
        Ok(())
    })
    .await
}

/// Lo stato degli aggiornamenti (DA7d): l'ultima vista, senza parlare con la
/// rete.
#[tauri::command]
pub fn update_status(controller: State<'_, Arc<Live>>) -> UpdateView {
    controller.current()
}

/// «Check now» (DA7d): cerca sul canale scelto e, col download automatico,
/// scarica. Un fallimento è nella vista che restituisce.
#[tauri::command]
pub async fn update_check(controller: State<'_, Arc<Live>>) -> Result<UpdateView, CommandError> {
    let controller = controller.inner().clone();
    on_worker(move || {
        settled(controller.check(Origin::Manual, crate::now_ms()));
        Ok(controller.current())
    })
    .await
}

/// «Download» (DA7d): scarica e verifica l'aggiornamento trovato.
#[tauri::command]
pub async fn update_download(controller: State<'_, Arc<Live>>) -> Result<UpdateView, CommandError> {
    let controller = controller.inner().clone();
    on_worker(move || {
        settled(controller.download());
        Ok(controller.current())
    })
    .await
}

/// «Restart to update» (DA7d): ferma il daemon, scrive il segnaposto, installa
/// e riavvia. Un fallimento è nella vista che restituisce, col daemon acceso
/// di nuovo se lo era.
#[tauri::command]
pub async fn update_install(
    app: AppHandle,
    monitor: State<'_, Arc<Monitor>>,
    controller: State<'_, Arc<Live>>,
) -> Result<UpdateView, CommandError> {
    let monitor = monitor.inner().clone();
    let controller = controller.inner().clone();
    let config = app
        .path()
        .app_config_dir()
        .map_err(|error| CommandError::internal(error.to_string()))?;
    on_worker(move || {
        let binary = daemon::daemon_binary;
        let mut daemon = DaemonGuard {
            monitor: &monitor,
            binary: &binary,
        };
        settled(controller.install(&mut daemon, &config));
        Ok(controller.current())
    })
    .await
}

/// Il daemon vero per l'installazione di un aggiornamento: i percorsi di DA2
/// e D15, gli stessi di «Stop daemon» e di «Start daemon».
struct DaemonGuard<'a> {
    monitor: &'a Monitor,
    binary: &'a daemon::Binary,
}

impl updater::DaemonControl for DaemonGuard<'_> {
    fn occupied(&self) -> bool {
        !matches!(daemon::presence(), daemon::Presence::Absent)
    }

    fn stop(&mut self) -> Result<(), DaemonError> {
        daemon::stop(self.monitor).map(|_| ())
    }

    fn start(&mut self) -> Result<(), DaemonError> {
        daemon::start_with(self.monitor, self.binary).map(|_| ())
    }
}

/// Le note di rilascio del pacchetto, nella lingua data: dalla cartella delle
/// risorse, dove il bundler le mette e, in sviluppo, il build script le copia
/// accanto al binario. Che non si leggino — la cartella non c'è, un file
/// manca o non vale — lo dice sullo standard error e vale come assenti: la
/// pagina ha una frase anche per questo.
pub(crate) fn release_notes_of(app: &AppHandle, language: &str) -> Option<ReleaseNotes> {
    let read = app
        .path()
        .resource_dir()
        .map_err(|error| release_notes::Unavailable::Unreadable(error.to_string()))
        .and_then(|directory| release_notes::read(&directory, language));
    match read {
        Ok(notes) => Some(notes),
        Err(unavailable) => {
            eprintln!("totum-desktop: what's new: note di rilascio non lette: {unavailable}");
            None
        }
    }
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
