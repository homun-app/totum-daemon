//! Applicazione desktop di Totum (DA1, DA2): l'applicazione Tauri 2 che vive
//! nella barra dei menu e governa il daemon dal canale amministrativo.
//!
//! - L'icona nella barra dei menu mostra e nasconde il popover con il clic
//!   sinistro e apre un menu con il clic destro («Open Totum», «Quit Totum»);
//!   su macOS è un'immagine template monocromatica.
//! - Il popover è 360×560, senza decorazioni, sempre in primo piano, nascosto
//!   all'avvio e quando perde il focus, e si apre sotto l'icona: mostra lo
//!   stato del daemon, ciò che aspetta l'utente, i telefoni e gli agenti.
//! - La finestra Connections, con decorazioni e nascosta all'avvio, si apre
//!   dal popover e da «Open Totum» e si nasconde alla chiusura; su macOS
//!   l'applicazione ha l'icona nel Dock soltanto finché è visibile.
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

mod commands;
mod connections;
pub mod daemon;
mod i18n;
mod popover;
mod tray;

use std::sync::Arc;

use tauri::{Emitter, Manager, RunEvent};

use crate::daemon::{DaemonView, Monitor};

/// Evento alla webview di una finestra appena mostrata: ricarica i suoi dati.
pub const WINDOW_SHOWN_EVENT: &str = "window-shown";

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
        .invoke_handler(tauri::generate_handler![
            commands::daemon_status,
            commands::daemon_start,
            commands::daemon_stop,
            commands::daemon_restart,
            commands::list_controllers,
            commands::revoke_controller,
            commands::open_connections,
            commands::quit_app,
        ])
        .setup(|app| {
            // L'applicazione vive nella barra dei menu: nessuna icona nel Dock
            // finché la finestra Connections è nascosta.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let handle = app.handle().clone();
            let monitor = Arc::new(Monitor::new(Box::new(move |previous, next| {
                announce(&handle, previous, next);
            })));
            monitor.spawn_observer();
            // La prima osservazione non è un cambiamento: la si scrive, così
            // il registro dice da dove si parte.
            eprintln!("totum-desktop: daemon {}", describe(&monitor.current()));
            app.manage(monitor);

            tray::create(app, i18n::Labels::english()?)?;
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
        })
        .build(tauri::generate_context!())
        .expect("error while running totum desktop application");

    app.run(|app, event| match event {
        // L'osservazione del daemon finisce con l'applicazione.
        RunEvent::Exit => {
            if let Some(monitor) = app.try_state::<Arc<Monitor>>() {
                monitor.halt();
            }
        }
        // Clic sull'icona nel Dock: la finestra Connections torna visibile.
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => {
            if let Err(error) = connections::show(app) {
                eprintln!("totum-desktop: {error}");
            }
        }
        _ => {}
    });
}

/// Una vista nuova: il passaggio da una fase all'altra è scritto sullo
/// standard error e la vista è emessa alle finestre, che non fanno polling.
fn announce(app: &tauri::AppHandle, previous: &DaemonView, next: &DaemonView) {
    let (from, to) = (describe(previous), describe(next));
    if from != to {
        eprintln!("totum-desktop: daemon {from} → {to}");
    }
    if let Err(error) = app.emit(commands::STATUS_EVENT, next) {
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
    use super::{DaemonView, describe};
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
}
