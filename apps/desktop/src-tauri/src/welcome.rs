//! La finestra `welcome` dell'applicazione (DA5): 466×558 — la larghezza della
//! bozza e l'altezza del suo contenuto, a cui si somma la barra del titolo del
//! sistema (AD-069) —, con decorazioni, non ridimensionabile, centrata e
//! nascosta all'avvio; è dichiarata in `tauri.conf.json` con l'etichetta
//! [`LABEL`] e aperta all'avvio finché il primo avvio è in attesa, e da «Show
//! the welcome again» nelle impostazioni.
//!
//! Chiuderla non distrugge nulla e non conclude il primo avvio: la finestra si
//! nasconde e `onboarding` resta in attesa, così riappare al prossimo avvio.
//! Ciò che dipende dalla finestra di pairing sul daemon è deciso da
//! [`Watcher`], come per la finestra di pairing: in ascolto la finestra del
//! daemon resta aperta fino alla scadenza, durante la conferma chiudere
//! equivale a «Decline». Su macOS l'applicazione vive senza icona nel Dock
//! finché questa finestra, Connections e quella di pairing sono nascoste.

use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager, Runtime, WebviewWindow};

use crate::connections;
use crate::daemon::Monitor;
use crate::i18n::{self, Labels};
use crate::pairing::{self, Watcher};
use crate::tray;

/// Etichetta della finestra in `tauri.conf.json` e nella capability.
pub const LABEL: &str = "welcome";

/// Mostra la finestra e la porta in primo piano. La webview, appena mostrata,
/// riparte dal primo passo con le scelte iniziali.
pub fn show<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let window = find(app)?;
    // Prima la politica, poi la finestra: con `Accessory` una finestra che
    // appare non prende il focus e l'applicazione resta senza icona nel Dock.
    connections::activate(app, true)?;
    window.set_title(&i18n::labels(app)?.windows.welcome)?;
    window.show()?;
    window.set_focus()?;
    // Una finestra che si apre mostra dati freschi: il daemon è osservato
    // subito, perché il secondo passo parte dal suo stato.
    if let Some(monitor) = app.try_state::<Arc<Monitor>>() {
        monitor.wake();
    }
    window.emit(crate::WINDOW_SHOWN_EVENT, ())
}

/// Chiude la finestra come se fosse stata chiusa dal sistema, senza concludere
/// il primo avvio. Se un telefono aspettava la conferma, il rifiuto parte su un
/// thread di lavoro — la finestra sparisce subito, senza attendere il daemon.
pub fn close<R: Runtime>(app: &AppHandle<R>) {
    let refusal = app
        .try_state::<Arc<Watcher>>()
        .and_then(|watcher| watcher.inner().closing());
    if let Some(pairing_id) = refusal {
        tauri::async_runtime::spawn_blocking(move || pairing::decline(&pairing_id));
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

/// Trova la finestra di benvenuto dell'applicazione.
pub fn find<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<WebviewWindow<R>> {
    app.get_webview_window(LABEL)
        .ok_or(tauri::Error::WindowNotFound)
}

/// Riscrive il titolo nella lingua dell'interfaccia: si chiama quando la lingua
/// cambia.
pub fn retitle<R: Runtime>(app: &AppHandle<R>, labels: &Labels) -> tauri::Result<()> {
    find(app)?.set_title(&labels.windows.welcome)
}
