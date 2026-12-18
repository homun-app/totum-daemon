//! Le finestre Connections (DA2) e pairing (DA3) con decorazioni: nascoste
//! all'avvio, dichiarate in `tauri.conf.json` e aperte dal popover e dal menu.
//! Connections è 980×680 e ridimensionabile, con l'etichetta [`LABEL`]; il
//! pairing è in [`crate::pairing::window`].
//!
//! Chiuderle non distrugge nulla: la finestra si nasconde e resta pronta per la
//! volta successiva. Su macOS l'applicazione vive senza icona nel Dock
//! (`Accessory`): finché una delle due è visibile la politica passa a `Regular`
//! e torna com'era quando entrambe sono nascoste.

use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::daemon::Monitor;
use crate::i18n;
use crate::pairing;

/// Etichetta della finestra in `tauri.conf.json` e nella capability.
pub const LABEL: &str = "connections";

/// Mostra la finestra e la porta in primo piano.
pub fn show<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let window = find(app)?;
    // Prima la politica, poi la finestra: con `Accessory` una finestra che
    // appare non prende il focus e l'applicazione resta senza icona nel Dock.
    activate(app, true)?;
    // Il titolo nella lingua dell'interfaccia: è ciò che il sistema mostra
    // nella barra e negli elenchi di finestre.
    window.set_title(&i18n::Labels::english()?.connections)?;
    window.show()?;
    window.set_focus()?;
    // Una finestra che si apre mostra dati freschi: il daemon è osservato
    // subito e la webview ricarica ciò che le serve.
    if let Some(monitor) = app.try_state::<Arc<Monitor>>() {
        monitor.wake();
    }
    window.emit(super::WINDOW_SHOWN_EVENT, ())
}

/// Nasconde la finestra come se fosse chiusa e ripristina la politica.
pub fn hide<R: Runtime>(app: &AppHandle<R>) {
    let hidden = find(app).and_then(|window| window.hide());
    if let Err(error) = hidden {
        eprintln!("totum-desktop: {error}");
    }
    if let Err(error) = sync(app) {
        eprintln!("totum-desktop: {error}");
    }
}

/// Trova la finestra Connections dell'applicazione.
pub fn find<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<tauri::WebviewWindow<R>> {
    app.get_webview_window(LABEL)
        .ok_or(tauri::Error::WindowNotFound)
}

/// Con `regular` l'applicazione ha l'icona nel Dock, altrimenti vive soltanto
/// nella barra dei menu. Sugli altri sistemi non c'è nulla da cambiare.
pub(crate) fn activate<R: Runtime>(app: &AppHandle<R>, regular: bool) -> tauri::Result<()> {
    #[cfg(target_os = "macos")]
    {
        app.set_activation_policy(if regular {
            tauri::ActivationPolicy::Regular
        } else {
            tauri::ActivationPolicy::Accessory
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, regular);
        Ok(())
    }
}

/// La politica che spetta allo stato delle finestre: `Regular` finché
/// Connections oppure la finestra di pairing è visibile, altrimenti
/// `Accessory`. Si chiama dopo averne nascosta una.
pub(crate) fn sync<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let visible = [LABEL, pairing::LABEL].into_iter().any(|label| {
        app.get_webview_window(label)
            .is_some_and(|window| window.is_visible().unwrap_or(false))
    });
    activate(app, visible)
}
