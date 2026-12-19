//! La finestra Connections (DA2) e quella di pairing (DA3) con decorazioni:
//! nascoste all'avvio, dichiarate in `tauri.conf.json` e aperte dal popover e
//! dal menu. Connections è 980×680 e ridimensionabile, con l'etichetta
//! [`LABEL`]; il pairing è in [`crate::pairing::window`] e, da DA5, il
//! benvenuto in [`crate::welcome`].
//!
//! Da DA4 la finestra Connections ha pagine, con la navigazione nella barra
//! laterale: Connections e le impostazioni, da DA4b anche Agents, da DA6 la
//! diagnostica, che sta prima delle impostazioni come nella bozza, e da DA7c
//! «What's new», fra Agents e la diagnostica. La pagina corrente è una verità
//! del processo — il titolo nativo la nomina e la webview la rilegge ogni
//! volta che la finestra viene mostrata, con l'evento [`WINDOW_SHOWN_EVENT`],
//! così menu dell'icona e barra laterale passano dallo stesso percorso.
//!
//! Chiuderla non distrugge nulla: la finestra si nasconde e resta pronta per la
//! volta successiva. Su macOS l'applicazione vive senza icona nel Dock
//! (`Accessory`): finché una di esse è visibile la politica passa a `Regular`
//! e torna com'era quando sono tutte nascoste.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::daemon::Monitor;
use crate::i18n::{self, Labels};

/// Etichetta della finestra in `tauri.conf.json` e nella capability.
pub const LABEL: &str = "connections";

/// Una pagina della finestra Connections.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Connections,
    /// Gli agenti che Totum collega (DA4b).
    Agents,
    /// Le cartelle da cui i telefoni possono avviare gli agenti (N6).
    Projects,
    /// Le note di rilascio (DA7c).
    WhatsNew,
    /// La diagnostica e il log del daemon (DA6).
    Diagnostics,
    /// Le impostazioni dell'applicazione (DA4).
    Settings,
}

impl Page {
    /// La pagina dal nome che la webview e il menu usano.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "connections" => Some(Self::Connections),
            "agents" => Some(Self::Agents),
            "projects" => Some(Self::Projects),
            "whatsNew" => Some(Self::WhatsNew),
            "diagnostics" => Some(Self::Diagnostics),
            "settings" => Some(Self::Settings),
            _ => None,
        }
    }
}

/// L'ultima pagina chiesta per la finestra: la webview la rilegge a ogni
/// apertura, perché l'evento di una finestra mostrata prima del suo
/// caricamento andrebbe perso.
#[derive(Default)]
pub struct Navigation(Mutex<Page>);

/// Mostra la finestra sulla pagina Connections e la porta in primo piano.
pub fn show<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    show_page(app, Page::Connections)
}

/// Mostra la finestra sulla pagina data e la porta in primo piano.
pub fn show_page<R: Runtime>(app: &AppHandle<R>, page: Page) -> tauri::Result<()> {
    let window = find(app)?;
    // Prima la politica, poi la finestra: con `Accessory` una finestra che
    // appare non prende il focus e l'applicazione resta senza icona nel Dock.
    activate(app, true)?;
    window.set_title(page_title(page, &i18n::labels(app)?))?;
    window.show()?;
    window.set_focus()?;
    // La pagina è decisa qui, prima che la webview la rilegga.
    if let Some(navigation) = app.try_state::<Navigation>() {
        *locked(&navigation.0) = page;
    }
    // Una finestra che si apre mostra dati freschi: il daemon è osservato
    // subito e la webview ricarica ciò che le serve, la pagina compresa.
    if let Some(monitor) = app.try_state::<Arc<Monitor>>() {
        monitor.wake();
    }
    window.emit(super::WINDOW_SHOWN_EVENT, ())
}

/// La pagina corrente della finestra.
pub fn current_page<R: Runtime>(app: &AppHandle<R>) -> Page {
    app.try_state::<Navigation>()
        .map_or(Page::default(), |navigation| *locked(&navigation.0))
}

/// Riscrive il titolo nella lingua dell'interfaccia: si chiama quando la lingua
/// cambia.
pub fn retitle<R: Runtime>(app: &AppHandle<R>, labels: &Labels) -> tauri::Result<()> {
    find(app)?.set_title(page_title(current_page(app), labels))
}

fn page_title(page: Page, labels: &Labels) -> &str {
    match page {
        Page::Connections => &labels.windows.connections,
        Page::Agents => &labels.windows.agents,
        Page::Projects => &labels.windows.projects,
        Page::WhatsNew => &labels.windows.whats_new,
        Page::Diagnostics => &labels.windows.diagnostics,
        Page::Settings => &labels.windows.settings,
    }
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
/// Connections, la finestra di pairing o quella di benvenuto è visibile,
/// altrimenti `Accessory`. Si chiama dopo averne nascosta una.
pub(crate) fn sync<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let visible = [LABEL, crate::pairing::LABEL, crate::welcome::LABEL]
        .into_iter()
        .any(|label| {
            app.get_webview_window(label)
                .is_some_and(|window| window.is_visible().unwrap_or(false))
        });
    activate(app, visible)
}

// Le callback dell'interfaccia non hanno un chiamante a cui restituire un
// errore: un lock avvelenato da un altro thread si usa lo stesso.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::Page;

    #[test]
    fn a_page_is_named_as_the_webview_and_the_menu_name_it() {
        assert_eq!(Page::parse("connections"), Some(Page::Connections));
        assert_eq!(Page::parse("agents"), Some(Page::Agents));
        assert_eq!(Page::parse("projects"), Some(Page::Projects));
        assert_eq!(Page::parse("whatsNew"), Some(Page::WhatsNew));
        assert_eq!(Page::parse("diagnostics"), Some(Page::Diagnostics));
        assert_eq!(Page::parse("settings"), Some(Page::Settings));
        assert_eq!(Page::default(), Page::Connections);
        // Un nome che non si conosce non è una pagina: niente ripieghi.
        for unknown in [
            "",
            "Settings",
            "Agenti",
            "agent",
            "pairing",
            "connection",
            "Diagnostics",
            "diagnostica",
            "Project",
            "progetti",
            "whatsnew",
            "whats_new",
            "whats-new",
            "WhatsNew",
            "novita",
        ] {
            assert_eq!(Page::parse(unknown), None, "{unknown:?}");
        }
    }
}
