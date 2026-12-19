//! La finestra Connections (DA2) e quella di pairing (DA3) con decorazioni:
//! nascoste all'avvio, dichiarate in `tauri.conf.json` e aperte dal popover e
//! dal menu. Connections è 1220×840, ridimensionabile fino a 980×680, con
//! l'etichetta [`LABEL`]; il pairing è in [`crate::pairing::window`] e, da DA5,
//! il benvenuto in [`crate::welcome`].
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
//!
//! La barra del titolo di Connections è sovrapposta al contenuto su macOS
//! (AD-069): `titleBarStyle: "Overlay"` e `hiddenTitle` in `tauri.conf.json`,
//! dove i pulsanti di sistema restano nella barra laterale come nella bozza e
//! la finestra si trascina da lì. Tauri applica quelle scelte soltanto su
//! macOS; su Windows e su Linux resta la barra del titolo del sistema. La
//! webview non legge la configurazione: al caricamento finito della pagina il
//! processo scrive `data-title-bar="overlay"` sulla radice del documento, e da
//! lì la barra laterale tiene il posto dei pulsanti e diventa la zona di
//! trascinamento ([`declare_title_bar`]).

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tauri::utils::TitleBarStyle;
use tauri::utils::config::WindowConfig;
use tauri::webview::{PageLoadEvent, Webview};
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

/// Vero se, nella configurazione data, la finestra d'etichetta `label` ha la
/// barra del titolo sovrapposta al contenuto.
pub fn title_bar_overlay(windows: &[WindowConfig], label: &str) -> bool {
    windows
        .iter()
        .any(|window| window.label == label && window.title_bar_style == TitleBarStyle::Overlay)
}

/// Lo script che dichiara alla webview la barra del titolo sovrapposta: lo
/// legge la barra laterale, che da lì tiene il posto dei pulsanti di sistema.
const TITLE_BAR_OVERLAY: &str = "document.documentElement.dataset.titleBar = 'overlay';";

/// Decide se la pagina che ha finito di caricarsi è quella di Connections su un
/// sistema che sovrappone la barra del titolo, e se la configurazione lo dice.
pub fn declares_title_bar(
    overlays: bool,
    finished: bool,
    label: &str,
    windows: &[WindowConfig],
) -> bool {
    overlays && finished && label == LABEL && title_bar_overlay(windows, LABEL)
}

/// Al caricamento finito di una pagina dice alla webview — soltanto a quella di
/// Connections, e soltanto su macOS — che la barra del titolo è sovrapposta al
/// contenuto. Un'istanza che non riesce a dirlo lascia la barra laterale senza
/// il posto dei pulsanti: lo dice sullo standard error e non ferma nulla.
pub fn declare_title_bar<R: Runtime>(webview: &Webview<R>, event: PageLoadEvent) {
    let config = webview.app_handle().config();
    if declares_title_bar(
        cfg!(target_os = "macos"),
        matches!(event, PageLoadEvent::Finished),
        webview.label(),
        &config.app.windows,
    ) && let Err(error) = webview.eval(TITLE_BAR_OVERLAY)
    {
        eprintln!("totum-desktop: barra del titolo non dichiarata alla webview: {error}");
    }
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
    use super::{LABEL, Page, TITLE_BAR_OVERLAY, declares_title_bar, title_bar_overlay};
    use tauri::utils::TitleBarStyle;
    use tauri::utils::config::{Config, WindowConfig};

    /// La configurazione dell'applicazione, com'è nel repository.
    fn config() -> Config {
        serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json")
    }

    fn window(label: &str) -> WindowConfig {
        config()
            .app
            .windows
            .into_iter()
            .find(|window| window.label == label)
            .unwrap_or_else(|| panic!("finestra {label:?}"))
    }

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

    #[test]
    fn the_windows_have_the_sizes_of_the_mockup() {
        // AD-069: le finestre come le disegna la bozza. Il popover è una
        // finestra trasparente grande quanto la sua scheda — senza ombra in
        // configurazione, perché l'ombra di macOS la mette il processo
        // (`popover::shadow`) —; Connections è 1220×840 e non scende sotto
        // 980×680, e nasce entro l'area di lavoro; pairing e benvenuto sono
        // larghe 466, con l'altezza del contenuto della bozza. L'altezza del
        // popover poi segue il contenuto (`popover::fit`).
        let popover = window("popover");
        // Larghezza quella della scheda; l'altezza dichiarata è quella della
        // tavola piena, e vale finché la webview non misura il contenuto.
        assert_eq!(popover.width, crate::popover::WIDTH);
        assert_eq!((popover.width, popover.height), (380.0, 616.0));
        assert!(popover.transparent);
        assert!(popover.always_on_top && popover.skip_taskbar);
        assert!(!(popover.decorations || popover.shadow || popover.resizable || popover.visible));

        let connections = window(LABEL);
        assert_eq!((connections.width, connections.height), (1220.0, 840.0));
        assert_eq!(
            (connections.min_width, connections.min_height),
            (Some(980.0), Some(680.0))
        );
        assert!(connections.resizable && connections.prevent_overflow.is_some());

        let pairing = window(crate::pairing::LABEL);
        assert_eq!((pairing.width, pairing.height), (466.0, 598.0));
        let welcome = window(crate::welcome::LABEL);
        assert_eq!((welcome.width, welcome.height), (466.0, 558.0));
        for small in [pairing, welcome] {
            assert!(small.decorations);
            assert!(!(small.transparent || small.resizable || small.visible));
        }
    }

    #[test]
    fn connections_is_the_only_window_with_the_overlay_title_bar() {
        let windows = &config().app.windows;
        assert!(title_bar_overlay(windows, LABEL));
        for other in ["popover", crate::pairing::LABEL, crate::welcome::LABEL] {
            assert!(!title_bar_overlay(windows, other), "{other}");
        }
        // Il titolo nativo resta alla finestra — lo legge Mission Control —,
        // ma la barra non lo mostra.
        assert!(window(LABEL).hidden_title);
        // Una finestra che la configurazione non dichiara non lo è.
        assert!(!title_bar_overlay(windows, "main"));
        let mut visible = window(LABEL);
        visible.title_bar_style = TitleBarStyle::Visible;
        assert!(!title_bar_overlay(&[visible], LABEL));
    }

    #[test]
    fn the_overlay_is_declared_only_to_connections_at_the_end_of_a_page_load() {
        let windows = &config().app.windows;
        assert!(declares_title_bar(true, true, LABEL, windows));
        // Non su Windows e su Linux, dove la barra del titolo è quella del
        // sistema; non all'inizio del caricamento, quando il documento non c'è;
        // non alle altre finestre.
        for (overlays, finished, label) in [
            (false, true, LABEL),
            (true, false, LABEL),
            (true, true, "popover"),
            (true, true, crate::pairing::LABEL),
            (true, true, crate::welcome::LABEL),
        ] {
            assert!(!declares_title_bar(overlays, finished, label, windows));
        }
        // Lo script scrive l'attributo che la barra laterale legge.
        assert!(TITLE_BAR_OVERLAY.contains("dataset.titleBar = 'overlay'"));
    }
}
