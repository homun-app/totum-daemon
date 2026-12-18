//! Applicazione desktop di Totum (DA1): lo scheletro dell'applicazione Tauri 2
//! che vive nella barra dei menu.
//!
//! - L'icona nella barra dei menu mostra e nasconde il popover con il clic
//!   sinistro e apre un menu con il clic destro («Open Totum», «Quit Totum»);
//!   su macOS è un'immagine template monocromatica.
//! - Il popover è l'unica finestra: 360×520, senza decorazioni, sempre in
//!   primo piano, nascosta all'avvio e quando perde il focus, e si apre sotto
//!   l'icona.
//! - Un secondo avvio mostra il popover della prima istanza ed esce
//!   (`tauri-plugin-single-instance`).
//! - Ogni testo visibile viene dai file di lingua in `src/i18n/locales`: sono
//!   quelli della webview, letti anche dal processo Rust per il menu nativo.
//!
//! In DA1 nessuna chiamata al daemon: «Quit» chiude soltanto l'applicazione
//! (`quit_app`), mai il daemon, che continua a funzionare.

mod i18n;
mod popover;
mod tray;

use tauri::Manager;

/// Comando chiamato dal pulsante «Quit» del popover: chiude l'applicazione e
/// lascia il daemon al suo lavoro.
#[tauri::command]
fn quit_app(app: tauri::AppHandle) {
    app.exit(0);
}

pub fn run() {
    tauri::Builder::default()
        // Per primo: una seconda istanza deve essere riconosciuta prima che il
        // resto dell'applicazione parta.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Err(error) = tray::show(app) {
                eprintln!("totum-desktop: {error}");
            }
        }))
        .plugin(tauri_plugin_positioner::init())
        .manage(popover::Memory::default())
        .invoke_handler(tauri::generate_handler![quit_app])
        .setup(|app| {
            // L'applicazione vive nella barra dei menu: nessuna icona nel Dock.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            tray::create(app, i18n::TrayMenu::english()?)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            // Il popover si nasconde quando perde il focus.
            if let tauri::WindowEvent::Focused(false) = event
                && window.label() == popover::LABEL
            {
                popover::unfocus(window.app_handle(), window);
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running totum desktop application");
}
