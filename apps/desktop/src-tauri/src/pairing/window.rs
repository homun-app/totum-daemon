//! La finestra `pairing` dell'applicazione (DA3): 466×598 — la larghezza della
//! bozza e l'altezza del suo contenuto, a cui si somma la barra del titolo del
//! sistema (AD-069) —, con decorazioni, non ridimensionabile, centrata e
//! nascosta all'avvio; è dichiarata in `tauri.conf.json` con l'etichetta
//! [`LABEL`] e aperta da «Pair a phone», nel popover e nell'intestazione di
//! Connections. Una sola alla volta.
//!
//! Chiuderla non distrugge nulla: la finestra si nasconde e resta pronta per la
//! volta successiva. Ciò che dipende dalla finestra sul daemon è deciso da
//! `Watcher`: durante l'ascolto resta aperta e scade da sola, durante la
//! conferma il rifiuto parte in secondo piano. Su macOS l'applicazione vive
//! senza icona nel Dock finché questa finestra e Connections sono nascoste.

use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager, Runtime, WebviewWindow};

use super::Watcher;
use crate::connections;
use crate::daemon::Monitor;
use crate::i18n::{self, Labels};
use crate::tray;

/// Etichetta della finestra in `tauri.conf.json` e nella capability.
pub const LABEL: &str = "pairing";

/// Mostra la finestra e la porta in primo piano; se seguiva una finestra del
/// daemon ancora viva, riprende a seguirla.
pub fn show<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let window = find(app)?;
    // Prima la politica, poi la finestra: con `Accessory` una finestra che
    // appare non prende il focus e l'applicazione resta senza icona nel Dock.
    connections::activate(app, true)?;
    window.set_title(&i18n::labels(app)?.windows.pairing)?;
    window.show()?;
    window.set_focus()?;
    // Una finestra che si apre mostra dati freschi: il daemon è osservato
    // subito, perché la webview decide dal suo stato se aprire il pairing.
    if let Some(monitor) = app.try_state::<Arc<Monitor>>() {
        monitor.wake();
    }
    if let Some(watcher) = app.try_state::<Arc<Watcher>>() {
        watcher.inner().resume();
    }
    // La webview, appena mostrata, rilegge lo stato della finestra e decide se
    // questa è una finestra nuova o quella lasciata in ascolto.
    window.emit(crate::WINDOW_SHOWN_EVENT, ())
}

/// Chiude la finestra come se fosse stata chiusa dal sistema: l'osservazione
/// si sospende e il rifiuto, se dovuto, parte su un thread di lavoro — la
/// finestra sparisce subito, senza attendere il daemon.
pub fn close<R: Runtime>(app: &AppHandle<R>) {
    let refusal = app
        .try_state::<Arc<Watcher>>()
        .and_then(|watcher| watcher.inner().closing());
    if let Some(pairing_id) = refusal {
        tauri::async_runtime::spawn_blocking(move || super::decline(&pairing_id));
    }
    hide(app);
}

/// Nasconde la finestra come se fosse chiusa e ripristina la politica.
fn hide<R: Runtime>(app: &AppHandle<R>) {
    let hidden = find(app).and_then(|window| window.hide());
    if let Err(error) = hidden {
        eprintln!("totum-desktop: {error}");
    }
    if let Err(error) = connections::sync(app) {
        eprintln!("totum-desktop: {error}");
    }
    // L'attesa della conferma, se c'era, è finita: l'icona torna com'era.
    tray::refresh(app);
}

/// Trova la finestra di pairing dell'applicazione.
pub fn find<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<WebviewWindow<R>> {
    app.get_webview_window(LABEL)
        .ok_or(tauri::Error::WindowNotFound)
}

/// Riscrive il titolo nella lingua dell'interfaccia: si chiama quando la lingua
/// cambia.
pub fn retitle<R: Runtime>(app: &AppHandle<R>, labels: &Labels) -> tauri::Result<()> {
    find(app)?.set_title(&labels.windows.pairing)
}

/// Vero se la finestra è visibile: la webview lo chiede al proprio avvio,
/// perché l'evento di una finestra mostrata prima del suo caricamento andrebbe
/// perso.
pub fn visible<R: Runtime>(app: &AppHandle<R>) -> bool {
    find(app)
        .and_then(|window| window.is_visible())
        .unwrap_or(false)
}

/// Vero se la finestra ha il focus: chi la sta guardando non ha bisogno di
/// una notifica che glielo dica.
pub fn focused<R: Runtime>(app: &AppHandle<R>) -> bool {
    find(app)
        .and_then(|window| window.is_focused())
        .unwrap_or(false)
}
