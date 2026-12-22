//! Applicazione desktop di Totum (DA1, DA2, DA3, DA4, DA4b, DA5, DA6, DA7e,
//! DA7f): l'applicazione Tauri 2 che vive nella barra dei menu e governa il
//! daemon dal canale amministrativo.
//!
//! - L'icona nella barra dei menu mostra e nasconde il popover con il clic
//!   sinistro e apre un menu con il clic destro («Open Totum», «Settings…»,
//!   «Quit Totum»); su macOS è la mascotte come immagine template
//!   monocromatica. Ha tre aspetti — normale, attesa con un puntino ambra
//!   quando qualcosa aspetta l'utente, fermo — scelti dalla vista del daemon
//!   e dalla finestra di pairing.
//! - Il popover è 380×616, una finestra trasparente e senza decorazioni — la
//!   scheda disegna da sé i suoi angoli e su macOS l'ombra la mette il sistema
//!   su richiesta del processo ([`popover::shadow`], AD-069) —, sempre in
//!   primo piano, nascosto all'avvio e quando perde il focus, e si apre sotto
//!   l'icona: mostra lo stato del daemon, ciò che aspetta l'utente, i telefoni
//!   e gli agenti.
//! - La finestra Connections, 1220×840 e nascosta all'avvio, si apre dal
//!   popover e da «Open Totum» e si nasconde alla chiusura: su macOS la barra
//!   del titolo è sovrapposta al contenuto e i pulsanti di sistema restano
//!   nella barra laterale ([`connections::declare_title_bar`]), su Windows e su
//!   Linux è quella del sistema; da DA4 ha due
//!   pagine, Connections e le impostazioni, con la navigazione nella barra
//!   laterale, da DA4b una terza, Agents, che collega Claude Code e ZCode, e
//!   da DA6 una quarta, Diagnostics, con i controlli, il log del daemon e il
//!   report da esportare.
//!   Su macOS l'applicazione ha l'icona nel Dock soltanto finché è
//!   visibile.
//! - La finestra di pairing (D12), con decorazioni, si apre da «Pair a phone»:
//!   mostra il QR disegnato nel processo Rust, chiede la conferma locale e
//!   segue la finestra del daemon con un thread.
//! - Le notifiche di sistema riguardano soltanto il computer: un telefono che
//!   aspetta la conferma, un agente che non riparte, il daemon che si ferma
//!   da solo. Le ultime due si spengono dalle impostazioni.
//! - Le preferenze dell'applicazione (DA4) — lingua, aspetto e notifiche —
//!   vivono in `settings.json` e sono una verità del processo: la lingua in
//!   uso decide i testi nativi e arriva alla webview, che applica l'aspetto.
//! - Gli agenti (DA4b) — Claude Code e ZCode — si collegano dalla pagina
//!   Agents: il processo installa il plugin di Claude Code con i comandi
//!   ufficiali di `claude plugin` e scrive le voci di `adapters.json` con lo
//!   schema di DA4, fermando e riavviando il daemon; la webview riceve le
//!   righe e le modifiche esatte.
//! - La pagina Projects (N6, AD-059) è [`projects`]: le cartelle da cui un
//!   telefono con l'azione `startSession` può avviare un agente, lette e
//!   cambiate con le funzioni della libreria di `totum projects` — il daemon
//!   fermato, la modifica sotto lock, il riavvio — con lo stesso schema di
//!   DA4. La cartella la sceglie l'utente col selettore di sistema, dal
//!   processo Rust; una fuori dalla radice osservata di un adapter riceve
//!   l'avviso. L'azione si concede a un telefono dalla tabella di Connections.
//! - Il primo avvio (DA5) è la finestra `welcome`, in tre passi: il benvenuto
//!   con la lingua, la preparazione del computer — notifiche, avvio al login,
//!   daemon e agenti — e il telefono. Si apre all'avvio finché `onboarding` è
//!   in attesa in `settings.json`; chiuderla a metà non lo conclude. Da
//!   «Show the welcome again» torna. L'avvio al login è un interruttore solo,
//!   che registra il daemon con le primitive della libreria e l'applicazione
//!   con il meccanismo del sistema ([`autostart`]).
//! - Su macOS in pacchetto (DA7e) il daemon è un agente di `SMAppService`, col
//!   plist in `Totum.app`: registrarlo lo avvia e toglierlo lo ferma, così
//!   l'interruttore ferma prima il daemon in modo ordinato; all'avvio il
//!   Launch Agent di DA5 migra nell'agente e, dopo un aggiornamento, l'agente
//!   si registra di nuovo ([`autostart::resume`]). Il permesso delle notifiche
//!   è quello vero del centro notifiche di Apple.
//! - La diagnostica e la disinstallazione (DA6) sono [`diagnostics`] e
//!   [`uninstall`]: i controlli sono composti nel processo da letture
//!   tipizzate — del `totum doctor` entrano i livelli, mai i dettagli con i
//!   percorsi —, il log si legge dal canale a daemon acceso e dalla radice
//!   sotto lock a daemon fermo, il report e il riassunto non contengono mai
//!   percorsi, nomi, impronte né identificativi; la disinstallazione è una
//!   sequenza di passi annunciati alla finestra, che si ferma al primo fallito
//!   e riprende da lì con «Try again». La finestra di salvataggio e gli
//!   appunti sono i plugin ufficiali di Tauri, usati dal processo (AD-060);
//!   nel menu dell'icona «Uninstall Totum…» compare su macOS con il tasto
//!   Opzione premuto. Da DA7f la stessa disinstallazione ha una forma da riga
//!   di comando — `--uninstall`, letta in `main` prima di avviare Tauri, con
//!   una riga per passo sullo standard error — che chiamano il
//!   disinstallatore di Windows e lo `prerm` del pacchetto Debian.
//! - La pagina «What's new» (DA7c) mostra le note di rilascio —
//!   [`release_notes`], un file per lingua fra le risorse del pacchetto — con
//!   le schede delle integrazioni, che si collegano da lì col percorso di
//!   DA4b. A ogni avvio la versione in esecuzione è confrontata con quella
//!   nota in `settings.json`: la prima esecuzione di una versione nuova porta
//!   il puntino ambra sulla voce della barra laterale, finché la pagina non si
//!   apre, e una notifica «Totum <v> is installed», una volta per versione, il
//!   cui clic apre la pagina (`announce_whats_new` e `tray::FollowUp`).
//! - Gli aggiornamenti (DA7d) sono [`updater`]: il processo cerca sul canale
//!   scelto in Settings → Updates trenta secondi dopo l'avvio — se l'ultimo
//!   controllo è più vecchio di un giorno — e poi ogni giorno, scarica e
//!   verifica con il plugin di Tauri, e installa fermando il daemon e
//!   riavviando. Il segnaposto `update-pending.json` fa trovare al riavvio il
//!   daemon acceso e la pagina «What's new» aperta. Fuori dall'applicazione
//!   installata, o senza la chiave pubblica nel pacchetto, non controlla e lo
//!   dice.
//! - Un secondo avvio mostra il popover della prima istanza ed esce
//!   (`tauri-plugin-single-instance`).
//! - Ogni testo visibile viene dai file di lingua in `src/i18n/locales`: sono
//!   quelli della webview, letti anche dal processo Rust per i testi nativi.
//!
//! L'applicazione non contiene il daemon: lo osserva dal canale amministrativo
//! — un thread interroga `getStatus` ogni due secondi ed emette l'evento
//! `daemon-status` soltanto quando la vista cambia — e lo avvia e lo ferma
//! con i comandi di `commands`. «Quit Totum», dal menu e dal popover, chiude
//! soltanto l'applicazione: il daemon resta acceso, perché fermarlo deve
//! essere un comando esplicito — «Stop daemon» nella finestra Connections,
//! dietro conferma, oppure `totum daemon stop`. Chiudere il popover non
//! ferma niente.

/// Gli agenti che l'applicazione collega (DA4b): pubblici per le prove di
/// flusso, che li guidano come i comandi Tauri.
pub mod agents;
pub mod autostart;
pub mod cli_tool;
mod commands;
mod connections;
pub mod daemon;
pub mod diagnostics;
mod i18n;
mod location;
mod notifications;
pub mod pairing;
pub mod permissions;
mod popover;
pub mod projects;
pub mod release_notes;
mod settings;
mod tray;
pub mod uninstall;
mod updater;
mod welcome;

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use tauri::{AppHandle, Emitter, Manager, RunEvent};

use crate::daemon::{DaemonView, Monitor};
use crate::pairing::Watcher;
use crate::settings::{Onboarding, Store};

/// La versione dell'applicazione, quella del suo pacchetto: è quella che
/// `check-versions.mjs` vuole uguale alle altre tre, quella che l'updater
/// confronta e quella di cui si scrivono le note di rilascio.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// L'identificatore del pacchetto, `identifier` di `tauri.conf.json`: dà il
/// nome alle cartelle dell'applicazione — la configurazione e i dati, che in
/// Tauri sono `app_config_dir` e `app_data_dir` —, che la forma da riga di
/// comando della disinstallazione trova senza avviarlo
/// ([`uninstall::directories`]).
pub(crate) const IDENTIFIER: &str = "com.homun.totum";

/// Evento alla webview di una finestra appena mostrata: ricarica i suoi dati.
pub const WINDOW_SHOWN_EVENT: &str = "window-shown";

/// L'istante dell'orologio, in millisecondi dall'epoca.
pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |passed| {
            u64::try_from(passed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Un errore di I/O verso l'utente o il registro: il dettaglio tecnico senza
/// il percorso, che l'errore non porta e l'applicazione non gli aggiunge.
pub(crate) fn io_detail(error: &std::io::Error) -> String {
    let kind = match error.kind() {
        std::io::ErrorKind::PermissionDenied => "permission denied",
        std::io::ErrorKind::NotFound => "the folder no longer exists",
        _ => return error.to_string(),
    };
    kind.to_owned()
}

pub fn run() {
    let app = tauri::Builder::default()
        // Per primo: una seconda istanza deve essere riconosciuta prima che il
        // resto dell'applicazione parta.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Err(error) = tray::show(app) {
                eprintln!("totum-desktop: {error}");
            }
        }))
        .plugin(tauri_plugin_positioner::init())
        // Le notifiche di sistema partono dal processo Rust: la webview non
        // ha il permesso di mostrarne.
        .plugin(tauri_plugin_notification::init())
        // DA6 (AD-060): la finestra di salvataggio del report e gli appunti
        // del riassunto, dal processo Rust; la webview non ne ha il permesso.
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        // DA7d (AD-064): il plugin degli aggiornamenti, usato dal processo Rust
        // dai comandi `update_check`, `update_download` e `update_install`: la
        // webview non ha il permesso dei suoi comandi. La chiave pubblica e i
        // ripieghi stanno in `plugins.updater` di `tauri.conf.json`.
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            commands::daemon_status,
            commands::daemon_start,
            commands::daemon_stop,
            commands::daemon_restart,
            commands::list_controllers,
            commands::revoke_controller,
            commands::open_connections,
            commands::show_page,
            commands::current_page,
            commands::settings_get,
            commands::settings_set,
            commands::autostart_status,
            commands::autostart_set,
            commands::autostart_open_login_items,
            commands::notification_permission,
            commands::notification_request,
            commands::open_notification_settings,
            commands::onboarding_finish,
            commands::show_welcome,
            commands::channel_config,
            commands::set_channel,
            commands::reset_identity,
            commands::agents_scan,
            commands::agents_connect,
            commands::agents_disconnect,
            commands::projects_list,
            commands::projects_pick_folder,
            commands::projects_add,
            commands::projects_remove,
            commands::set_controller_permissions,
            commands::rename_controller,
            commands::cli_tool_status,
            commands::cli_tool_install,
            commands::open_pairing,
            commands::pairing_open,
            commands::pairing_status,
            commands::pairing_confirm,
            commands::pairing_replace,
            commands::close_pairing,
            commands::pairing_window_visible,
            commands::diagnostics_view,
            commands::diagnostics_log,
            commands::copy_text,
            commands::export_report,
            commands::uninstall_plan,
            commands::uninstall_run,
            commands::reveal_in_finder,
            commands::whats_new_view,
            commands::whats_new_seen,
            commands::update_status,
            commands::update_check,
            commands::update_download,
            commands::update_install,
            commands::popover_fit,
            commands::quit_app,
        ])
        // A ogni pagina che ha finito di caricarsi: alla webview di
        // Connections, su macOS, che la barra del titolo è sovrapposta al
        // contenuto (AD-069). Le altre finestre e gli altri sistemi non
        // ricevono nulla.
        .on_page_load(|webview, payload| {
            connections::declare_title_bar(webview, payload.event());
        })
        .setup(|app| {
            // L'applicazione vive nella barra dei menu: nessuna icona nel Dock
            // finché le finestre con decorazioni sono nascoste.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            // Il popover è trasparente (AD-069): su macOS l'ombra attorno alla
            // scheda la mette il sistema, se il processo gliela chiede. Una
            // finestra che non la riceve resta senza ombra, non senza popover.
            if let Some(window) = app.get_webview_window(popover::LABEL)
                && let Err(error) = popover::shadow(&window)
            {
                eprintln!("totum-desktop: ombra del popover: {error}");
            }
            // L'apertura del popover aspetta la misura della sua scheda, che
            // fa la webview: una sola alla volta.
            app.manage(popover::Opening::default());

            let handle = app.handle().clone();
            let monitor = Arc::new(Monitor::new(Box::new(move |previous, next| {
                announce(&handle, previous, next);
            })));
            monitor.spawn_observer();
            // La prima osservazione non è un cambiamento: la si scrive, così
            // il registro dice da dove si parte.
            eprintln!("totum-desktop: daemon {}", describe(&monitor.current()));
            app.manage(Arc::clone(&monitor));
            // AD-072: l'identificativo di build del `totum-daemon` del
            // pacchetto, letto una volta all'avvio.
            let build = daemon::build::shared();
            eprintln!(
                "totum-desktop: identificativo di build del pacchetto: {}",
                build
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .bundle()
                    .unwrap_or("sconosciuto")
            );
            app.manage(build);

            // Le preferenze prima del menu e dei titoli: i testi nativi
            // nascono già nella lingua in uso. Il documento è quello
            // dell'applicazione, non del daemon: valori iniziali se manca.
            let directory = app.path().app_config_dir()?;
            let store = Arc::new(Store::load(directory.join(settings::FILE)));
            // DA7d: il segnaposto di un aggiornamento installato si consuma
            // ora, prima che compaia qualcosa — finestre, icona, pagina —, così
            // un avvio che non va avanti non lo trova due volte. Dice se il
            // daemon va riportato acceso e se questa è la prima esecuzione
            // della versione nuova.
            let taken = updater::pending::take(&directory);
            let consumed = updater::pending::consume(&taken, VERSION);
            if let updater::pending::Taken::Invalid(detail) = &taken {
                eprintln!("totum-desktop: updates: segnaposto non compreso: {detail}");
            }
            eprintln!("totum-desktop: updates: {consumed:?}");
            // DA7c: a ogni avvio la versione in esecuzione è confrontata con
            // quella nota. La prima esecuzione in assoluto la scrive soltanto;
            // la prima di una versione nuova ha da annunciarla, in fondo.
            let (observed, saved) = store.observe_version(VERSION, now_ms());
            if let Err(error) = saved {
                eprintln!(
                    "totum-desktop: what's new: la versione nota non è scritta: {}",
                    io_detail(&error)
                );
            }
            eprintln!("totum-desktop: what's new: {observed:?}");
            app.manage(Arc::clone(&store));
            app.manage(connections::Navigation::default());

            tray::create(app, i18n::labels(app.handle())?)?;
            // L'aspetto dell'icona e la finestra di pairing seguita: dopo
            // l'icona, così la prima scelta la ridisegna davvero.
            app.manage(tray::Current::default());
            // DA6: la voce facoltativa del menu e il tasto Opzione seguito.
            app.manage(tray::Optional::default());
            app.manage(tray::Hovering::default());
            // DA7c: la pagina che apre il clic sulla notifica di una versione
            // installata. Su macOS soltanto, dove l'attivazione dell'applicazione
            // arriva come `Reopen`.
            #[cfg(target_os = "macos")]
            app.manage(tray::FollowUp::default());
            app.manage(Arc::new(Watcher::new(app.handle().clone())));
            tray::refresh(app.handle());

            // DA7d: gli aggiornamenti. Il controller è creato dopo l'icona,
            // così la notifica di un pacchetto pronto trova tutto al suo posto;
            // il thread dei controlli automatici parte con l'istante di ora.
            let controller = updater::controller(app, Arc::clone(&store));
            app.manage(Arc::clone(&controller));
            controller.spawn_scheduler(now_ms());

            // Il daemon dopo un aggiornamento di DA7d e la migrazione dell'avvio
            // al login (DA7e), su un thread di lavoro — fermare e avviare il
            // daemon attendono — e dopo l'icona, così i cambi di vista che
            // provocano trovano tutto al suo posto.
            let resumed = Arc::clone(&monitor);
            let handle = app.handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                autostart::resume(&consumed, &resumed);
                // AD-072: il daemon che ha trovato acceso è di questa build?
                // Dopo l'avvio al login, che può averlo ripartito da solo.
                daemon::build::supervise(&handle);
            });

            // Il primo avvio (DA5): finché il benvenuto è in attesa, ogni
            // avvio lo mostra — anche se la volta prima è stato chiuso a
            // metà. Un benvenuto che non si mostra non ferma l'applicazione:
            // l'icona e il popover funzionano sempre.
            let pending_onboarding = app
                .try_state::<Arc<Store>>()
                .is_some_and(|store| store.current().onboarding == Onboarding::Pending);
            if pending_onboarding && let Err(error) = welcome::show(app.handle()) {
                eprintln!("totum-desktop: benvenuto non mostrato: {error}");
            }
            // Dopo un aggiornamento installato dall'applicazione la pagina
            // «What's new» si apre da sola — a meno che il benvenuto non abbia
            // la precedenza — e la copia dell'hook di Claude Code si rinfresca.
            // La notifica della versione installata non serve: la pagina è già
            // davanti agli occhi.
            if consumed.updated() {
                after_update(app.handle(), pending_onboarding);
            }
            if observed.announce() && !consumed.updated() {
                announce_whats_new(app.handle());
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // Il popover si nasconde quando perde il focus.
            if window.label() == popover::LABEL
                && let tauri::WindowEvent::Focused(false) = event
            {
                popover::unfocus(window.app_handle(), window);
            }
            // Chiudere Connections la nasconde: l'applicazione resta nella
            // barra dei menu e la politica di attivazione torna quella di
            // sempre.
            if window.label() == connections::LABEL
                && let tauri::WindowEvent::CloseRequested { api, .. } = event
            {
                api.prevent_close();
                connections::hide(window.app_handle());
            }
            // Chiudere la finestra di pairing, come fa il sistema, è chiuderla
            // dai suoi pulsanti: in ascolto la finestra del daemon resta aperta
            // fino alla scadenza, durante la conferma equivale a «Decline».
            if window.label() == pairing::LABEL
                && let tauri::WindowEvent::CloseRequested { api, .. } = event
            {
                api.prevent_close();
                pairing::window::close(window.app_handle());
            }
            // Chiudere il benvenuto non lo conclude: la finestra si nasconde e
            // riappare al prossimo avvio, finché non è saltato o completato.
            if window.label() == welcome::LABEL
                && let tauri::WindowEvent::CloseRequested { api, .. } = event
            {
                api.prevent_close();
                welcome::close(window.app_handle());
            }
        })
        .build(tauri::generate_context!())
        .expect("error while running totum desktop application");

    app.run(|app, event| match event {
        // L'osservazione del daemon finisce con l'applicazione.
        RunEvent::Exit => {
            if let Some(monitor) = app.try_state::<Arc<Monitor>>() {
                monitor.halt();
            }
            if let Some(watcher) = app.try_state::<Arc<Watcher>>() {
                watcher.halt();
            }
            if let Some(controller) = app.try_state::<Arc<updater::Live>>() {
                controller.halt();
            }
        }
        // Clic sull'icona nel Dock, o su una notifica: se un telefono aspetta
        // la conferma torna la finestra di pairing; se la notifica era quella
        // di una versione installata (DA7c), la pagina «What's new»; altrimenti
        // Connections.
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => {
            let confirming = app
                .try_state::<Arc<Watcher>>()
                .is_some_and(|watcher| watcher.confirming());
            let followed = app
                .try_state::<tray::FollowUp>()
                .and_then(|follow_up| follow_up.take());
            let shown = if confirming {
                pairing::window::show(app)
            } else if let Some(page) = followed {
                connections::show_page(app, page)
            } else {
                connections::show(app)
            };
            if let Err(error) = shown {
                eprintln!("totum-desktop: {error}");
            }
        }
        _ => {}
    });
}

/// «Totum <v> is installed» (DA7c): la prima esecuzione di una versione nuova
/// la annuncia, e su macOS — dove l'attivazione dell'applicazione arriva come
/// `Reopen` — un clic sulla notifica apre la pagina «What's new». Senza le
/// note di quella versione — un pacchetto che non le porta — non c'è una
/// pagina da mostrare, e non si annuncia nulla.
fn announce_whats_new(app: &AppHandle) {
    let Some(store) = app.try_state::<Arc<Store>>() else {
        return;
    };
    let language = store.view().effective_language;
    match commands::release_notes_of(app, &language) {
        Some(notes) if notes.has_notes(VERSION) => {
            // Il clic sulla notifica apre la pagina su macOS, dov'è
            // `Reopen`; altrove non c'è nessuno che segua la notifica.
            #[cfg(target_os = "macos")]
            if let Some(follow_up) = app.try_state::<tray::FollowUp>() {
                follow_up.set(connections::Page::WhatsNew);
            }
            eprintln!("totum-desktop: what's new: versione {VERSION} annunciata");
            notifications::show(
                app,
                &notifications::Notice::Installed {
                    version: VERSION.to_owned(),
                },
            );
        }
        Some(_) => eprintln!(
            "totum-desktop: what's new: la versione {VERSION} non ha note di rilascio: nessuna notifica"
        ),
        None => {}
    }
}

/// Il primo avvio dopo un aggiornamento installato dall'applicazione (DA7d):
/// la pagina «What's new» si apre da sola — è quella che DA7c annuncia con la
/// notifica, che qui non serve — e la copia dell'hook di Claude Code nel
/// marketplace locale si ricompone dal pacchetto nuovo, se Claude Code è
/// collegato. Con il benvenuto in attesa è quello ad avere la precedenza: la
/// pagina resta segnalata dal puntino.
fn after_update(app: &AppHandle, welcome_pending: bool) {
    if !welcome_pending && let Err(error) = connections::show_page(app, connections::Page::WhatsNew)
    {
        eprintln!("totum-desktop: what's new dopo l'aggiornamento non mostrato: {error}");
    }
    let places = match commands::places(app) {
        Ok(places) => places,
        Err(error) => return eprintln!("totum-desktop: updates: {error:?}"),
    };
    let store = app.state::<Arc<Store>>().inner().clone();
    tauri::async_runtime::spawn_blocking(move || match agents::refresh_hook(&places) {
        Ok(true) => {
            eprintln!("totum-desktop: updates: la copia dell'hook di Claude Code è rinfrescata");
            if let Err(error) = store.set_hook_version(VERSION) {
                eprintln!(
                    "totum-desktop: updates: la versione della copia dell'hook non è scritta: {}",
                    io_detail(&error)
                );
            }
        }
        Ok(false) => {}
        Err(error) => eprintln!(
            "totum-desktop: updates: la copia dell'hook di Claude Code non è rinfrescata: {error}"
        ),
    });
}

/// Una vista nuova: il passaggio da una fase all'altra è scritto sullo
/// standard error e la vista è emessa alle finestre, che non fanno polling.
/// Poi ciò che il processo fa da sé: l'icona riprende il suo aspetto e le
/// notifiche che nascono dal cambiamento — meno quelle spente nelle
/// preferenze — sono mostrate.
fn announce(app: &tauri::AppHandle, previous: &DaemonView, next: &DaemonView) {
    let (from, to) = (describe(previous), describe(next));
    if from != to {
        eprintln!("totum-desktop: daemon {from} → {to}");
    }
    if let Err(error) = app.emit(commands::STATUS_EVENT, next) {
        eprintln!("totum-desktop: {error}");
    }
    tray::refresh(app);
    let preferences = app
        .try_state::<Arc<Store>>()
        .map_or(Default::default(), |store| store.current().notifications);
    for notice in notifications::on_daemon_change(previous, next, &preferences) {
        notifications::show(app, &notice);
    }
    // AD-072: ogni volta che il daemon risponde è confrontato col pacchetto —
    // all'avvio e ogni volta che torna a rispondere.
    if matches!(next, DaemonView::Running { .. }) {
        daemon::build::supervise(app);
    }
}

/// Le preferenze sono cambiate: i testi nativi — il menu dell'icona e i titoli
/// delle finestre — passano alla lingua in uso, poi la vista nuova è emessa a
/// tutte le finestre, che cambiano lingua e aspetto da sole.
fn settings_changed(app: &tauri::AppHandle, view: &settings::SettingsView) {
    match i18n::labels(app) {
        Ok(labels) => {
            tray::relabel(app, &labels);
            for retitled in [
                connections::retitle(app, &labels),
                pairing::window::retitle(app, &labels),
                welcome::retitle(app, &labels),
            ] {
                if let Err(error) = retitled {
                    eprintln!("totum-desktop: {error}");
                }
            }
        }
        Err(error) => eprintln!("totum-desktop: {error}"),
    }
    if let Err(error) = app.emit(commands::SETTINGS_EVENT, view) {
        eprintln!("totum-desktop: {error}");
    }
}

/// La fase della vista, con la categoria quando è un errore.
fn describe(view: &DaemonView) -> String {
    match view {
        DaemonView::Error { kind, .. } => format!("error({kind:?})"),
        other => daemon::phase(other).to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{DaemonView, IDENTIFIER, VERSION, describe, now_ms};
    use crate::daemon::ErrorKind;

    #[test]
    fn a_phase_is_named_and_an_error_carries_its_category() {
        assert_eq!(describe(&DaemonView::Stopped), "stopped");
        assert_eq!(describe(&DaemonView::Starting), "starting");
        assert_eq!(describe(&DaemonView::Stopping), "stopping");
        assert_eq!(
            describe(&DaemonView::Error {
                kind: ErrorKind::StateAbsent,
                message: "dettaglio".to_owned()
            }),
            "error(StateAbsent)"
        );
    }

    #[test]
    fn the_version_is_the_package_one_and_the_clock_counts_milliseconds() {
        // La versione è quella del pacchetto, che `check-versions.mjs` vuole
        // uguale alle altre tre; l'orologio è dopo il 2023 e cresce.
        assert_eq!(VERSION, env!("CARGO_PKG_VERSION"));
        assert!(!VERSION.is_empty());
        let before = now_ms();
        assert!(before > 1_700_000_000_000);
        assert!(now_ms() >= before);
    }

    #[test]
    fn the_identifier_is_the_one_of_the_package() {
        // È `identifier` di `tauri.conf.json`: le cartelle che il processo
        // trova senza Tauri devono chiamarsi come quelle che Tauri trova.
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json");
        assert_eq!(config["identifier"], IDENTIFIER);
    }
}
