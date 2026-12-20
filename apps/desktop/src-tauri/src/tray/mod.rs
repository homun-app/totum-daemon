//! L'icona nella barra dei menu: il clic sinistro mostra o nasconde il popover,
//! il clic destro apre il menu «Open Totum» / «Settings…» / «Quit Totum». Ha
//! tre aspetti — normale, attesa e fermo — scelti dalla vista del daemon
//! ([`aspect`]) e ridisegnati soltanto quando cambiano ([`refresh`]).
//!
//! Da DA2 «Open Totum» apre la finestra Connections. Da DA4 «Settings…» apre la
//! stessa finestra sulla pagina delle impostazioni, e le voci si riscrivono
//! nella lingua dell'interfaccia quando cambia ([`relabel`]). Da DA6
//! «Diagnostics…» apre la diagnostica e, su macOS, «Uninstall Totum…» sta nel
//! menu soltanto con il tasto Opzione premuto ([`option`]). «Quit Totum»
//! chiude soltanto l'applicazione, come in DA1: il daemon non viene toccato e
//! continua a funzionare.

mod aspect;
mod option;

use crate::uninstall;
use option::Watch;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tauri::Emitter;
use tauri::image::Image;
use tauri::menu::{IsMenuItem, Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent, TrayIconId};
use tauri::{App, AppHandle, Manager, PhysicalPosition, Rect, Runtime, WebviewWindow};
use tauri_plugin_positioner::{Position, WindowExt, on_tray_event};

use crate::connections;
use crate::daemon::Monitor;
use crate::i18n::Labels;
use crate::pairing::Watcher;
use crate::popover::{self, Toggle};
use aspect::Aspect;

const ID: &str = "main";

const MENU_OPEN: &str = "open";
const MENU_DIAGNOSTICS: &str = "diagnostics";
const MENU_SETTINGS: &str = "settings";
const MENU_UNINSTALL: &str = "uninstall";
const MENU_QUIT: &str = "quit";

/// L'icona nella barra dei menu su macOS: la mascotte di Totum — il corpo
/// pieno, con i due occhi come buchi — come immagine template, nera su
/// trasparente, che il sistema ricolora con la barra dei menu.
///
/// È RGBA grezzo, 44×44 pixel — 22 punti a 2x, con il corpo che ne occupa 36
/// —, come lo scrive `scripts/make-icons.mjs` da
/// `icons/source/tray-template.svg`: tauri legge i PNG soltanto con la
/// feature `image-png`, che l'applicazione non accende.
const TEMPLATE: &[u8] = include_bytes!("../../icons/tray-template.rgba");
const TEMPLATE_SIZE: u32 = 44;

fn template() -> Image<'static> {
    Image::new_owned(TEMPLATE.to_vec(), TEMPLATE_SIZE, TEMPLATE_SIZE)
}

/// L'aspetto mostrato ora: `None` finché l'icona non è stata scelta almeno
/// una volta. È lo stato che evita di ridisegnare la stessa icona a ogni
/// cambiamento della vista.
#[derive(Default)]
pub struct Current(Mutex<Option<Aspect>>);

/// Se il menu mostra «Uninstall Totum…»: su macOS soltanto con il tasto
/// Opzione premuto, altrove mai.
#[derive(Default)]
pub struct Optional(Mutex<bool>);

/// La pagina che apre il prossimo clic su una notifica (DA7c): la imposta chi
/// mostra «Totum <v> is installed» e la consuma l'attivazione che ne segue,
/// una volta sola — il clic sull'icona nel Dock e le altre notifiche aprono
/// Connections come sempre. Esiste soltanto su macOS, dove l'attivazione
/// dell'applicazione arriva come `RunEvent::Reopen`: sugli altri sistemi
/// nessuno la leggerebbe.
#[cfg(target_os = "macos")]
#[derive(Default)]
pub struct FollowUp(Mutex<Option<connections::Page>>);

#[cfg(target_os = "macos")]
impl FollowUp {
    /// La prossima attivazione dell'applicazione apre questa pagina.
    pub fn set(&self, page: connections::Page) {
        *locked(&self.0) = Some(page);
    }

    /// La pagina da aprire, se l'attivazione la aspetta: la lettura la consuma.
    pub fn take(&self) -> Option<connections::Page> {
        locked(&self.0).take()
    }
}

/// Il thread che segue il tasto Opzione finché il puntatore resta sull'icona.
#[derive(Default)]
pub struct Hovering(Mutex<Option<Watch>>);

/// Crea l'icona nella barra dei menu con il suo menu.
pub fn create<R: Runtime>(app: &mut App<R>, labels: Labels) -> tauri::Result<()> {
    let menu = menu(app, &labels, false)?;

    let builder = TrayIconBuilder::with_id(ID)
        .menu(&menu)
        // Il clic sinistro è del popover: il menu resta al clic destro.
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            // La finestra Connections: «Open Totum» apre l'applicazione.
            MENU_OPEN => report(connections::show(app)),
            // La stessa finestra sulla diagnostica (DA6).
            MENU_DIAGNOSTICS => report(connections::show_page(app, connections::Page::Diagnostics)),
            // La stessa finestra sulle impostazioni.
            MENU_SETTINGS => report(connections::show_page(app, connections::Page::Settings)),
            // Il foglio della disinstallazione, sulle impostazioni (DA6): la
            // voce c'è soltanto con il tasto Opzione premuto.
            MENU_UNINSTALL => report(uninstall::open(app)),
            // Chiude soltanto l'applicazione: il daemon non viene toccato e
            // continua a funzionare. Si ferma soltanto con «Stop daemon»
            // nella finestra Connections, dietro conferma, oppure con
            // `totum daemon stop`.
            MENU_QUIT => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            // `Position::TrayCenter` conosce la posizione dell'icona soltanto
            // dagli eventi che le vengono inoltrati: prima si registra, poi si usa.
            on_tray_event(tray.app_handle(), &event);
            match event {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Down,
                    ..
                } => popover::press(tray.app_handle()),
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } => report(toggle(tray.app_handle())),
                // Il puntatore entra nell'icona o la lascia: finché resta, su
                // macOS, si segue il tasto Opzione.
                TrayIconEvent::Enter { .. } => hover(tray.app_handle(), true),
                TrayIconEvent::Leave { .. } => hover(tray.app_handle(), false),
                _ => {}
            }
        });

    #[cfg(target_os = "macos")]
    let builder = builder.icon_templated(template());

    // Windows e Linux non hanno le immagini template: mostrano l'icona
    // dell'applicazione, che resta leggibile sulle barre chiare e scure.
    #[cfg(not(target_os = "macos"))]
    let builder = {
        let icon = app
            .default_window_icon()
            .cloned()
            .map(Image::to_owned)
            .unwrap_or_else(template);
        builder.icon(icon)
    };

    builder.build(app)?;
    Ok(())
}

/// Il menu dell'icona, nella lingua dell'interfaccia: «Uninstall Totum…»
/// soltanto con `optional`, che su macOS è il tasto Opzione premuto.
fn menu<R: Runtime, M: Manager<R>>(
    app: &M,
    labels: &Labels,
    optional: bool,
) -> tauri::Result<Menu<R>> {
    let open = MenuItem::with_id(app, MENU_OPEN, &labels.menu.open, true, None::<&str>)?;
    let diagnostics = MenuItem::with_id(
        app,
        MENU_DIAGNOSTICS,
        &labels.menu.diagnostics,
        true,
        None::<&str>,
    )?;
    let settings = MenuItem::with_id(
        app,
        MENU_SETTINGS,
        &labels.menu.settings,
        true,
        None::<&str>,
    )?;
    let uninstall = MenuItem::with_id(
        app,
        MENU_UNINSTALL,
        &labels.menu.uninstall,
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, MENU_QUIT, &labels.menu.quit, true, None::<&str>)?;
    let mut items: Vec<&dyn IsMenuItem<R>> = vec![&open, &diagnostics, &settings];
    if optional {
        items.push(&uninstall);
    }
    items.push(&quit);
    Menu::with_items(app, &items)
}

/// Se il menu mostra «Uninstall Totum…»: lo stato del tasto Opzione, che su
/// macOS cambia mentre il puntatore è sull'icona.
fn shows_uninstall<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.try_state::<Optional>()
        .is_some_and(|state| *locked(&state.0))
}

/// Riscrive il menu dell'icona con i testi dati: si chiama quando la lingua
/// dell'interfaccia cambia. Le voci mantengono il loro identificativo, quindi
/// il menu continua a fare ciò che faceva.
pub fn relabel<R: Runtime>(app: &AppHandle<R>, labels: &Labels) {
    let Some(tray) = app.tray_by_id(ID) else {
        return;
    };
    let next = menu(app, labels, shows_uninstall(app)).and_then(|next| tray.set_menu(Some(next)));
    if let Err(error) = next {
        eprintln!("totum-desktop: {error}");
    }
}

/// Mostra nel menu, o toglie, «Uninstall Totum…»: lo chiama dal thread
/// dell'interfaccia chi segue il tasto Opzione ([`option`]), quando lo stato
/// del tasto cambia. Uno stato che non cambia non riscrive nulla.
pub fn optional<R: Runtime>(app: &AppHandle<R>, pressed: bool) {
    let Some(current) = app.try_state::<Optional>() else {
        return;
    };
    {
        let mut shown = locked(&current.0);
        if *shown == pressed {
            return;
        }
        *shown = pressed;
    }
    let labels = match crate::i18n::labels(app) {
        Ok(labels) => labels,
        Err(error) => return eprintln!("totum-desktop: {error}"),
    };
    relabel(app, &labels);
}

/// Il puntatore è entrato nell'icona o l'ha lasciata. Su macOS, finché resta,
/// un thread legge lo stato del tasto Opzione e il menu lo segue; uscito, il
/// thread finisce. Altrove non c'è nulla da seguire.
pub fn hover<R: Runtime>(app: &AppHandle<R>, inside: bool) {
    if !cfg!(target_os = "macos") {
        return;
    }
    if let Some(hovering) = app.try_state::<Hovering>() {
        *locked(&hovering.0) = inside.then(|| Watch::start(app));
    }
}

/// Sceglie l'aspetto dall'ultima vista del daemon e dalla finestra di pairing
/// e, se è cambiato, ridisegna l'icona. Si chiama a ogni cambiamento dell'una
/// o dell'altra: un aspetto che non cambia non ridisegna niente.
pub fn refresh<R: Runtime>(app: &AppHandle<R>) {
    let Some(view) = app
        .try_state::<Arc<Monitor>>()
        .map(|monitor| monitor.current())
    else {
        return;
    };
    let confirming = app
        .try_state::<Arc<Watcher>>()
        .is_some_and(|watcher| watcher.confirming());
    let next = aspect::of(&view, confirming);
    let Some(current) = app.try_state::<Current>() else {
        return;
    };
    {
        let mut shown = locked(&current.0);
        if *shown == Some(next) {
            return;
        }
        *shown = Some(next);
    }
    if let Err(error) = paint(app, next) {
        eprintln!("totum-desktop: {error}");
    }
}

/// Ridisegna l'icona con l'aspetto dato.
fn paint<R: Runtime>(app: &AppHandle<R>, next: Aspect) -> tauri::Result<()> {
    let Some(tray) = app.tray_by_id(ID) else {
        return Ok(());
    };
    // Su macOS l'icona è il template, che il sistema ricolora; in attesa
    // diventa un adesivo a colori e smette di essere un template.
    #[cfg(target_os = "macos")]
    let drawn = {
        let icon = Image::new_owned(
            match next {
                Aspect::Normal => TEMPLATE.to_vec(),
                Aspect::Stopped => aspect::with_opacity(TEMPLATE, aspect::STOPPED_OPACITY),
                Aspect::Attention => aspect::with_badge(
                    &aspect::sticker(TEMPLATE, TEMPLATE_SIZE, TEMPLATE_SIZE),
                    TEMPLATE_SIZE,
                    TEMPLATE_SIZE,
                ),
            },
            TEMPLATE_SIZE,
            TEMPLATE_SIZE,
        );
        if matches!(next, Aspect::Attention) {
            tray.set_icon(Some(icon))
        } else {
            tray.set_icon_templated(Some(icon))
        }
    };
    // Windows e Linux non hanno le immagini template: mostrano l'icona
    // dell'applicazione a colori, nelle stesse tre varianti.
    #[cfg(not(target_os = "macos"))]
    let drawn = {
        let Some(base) = app.default_window_icon() else {
            return Ok(());
        };
        let (width, height) = (base.width(), base.height());
        let rgba = match next {
            Aspect::Normal => base.rgba().to_vec(),
            Aspect::Stopped => aspect::with_opacity(base.rgba(), aspect::STOPPED_OPACITY),
            Aspect::Attention => aspect::with_badge(base.rgba(), width, height),
        };
        tray.set_icon(Some(Image::new_owned(rgba, width, height)))
    };
    drawn
}

// Le callback dell'interfaccia non hanno un chiamante a cui restituire un
// errore: un lock avvelenato da un altro thread si usa lo stesso.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Mostra il popover sotto l'icona: è ciò che fa un secondo avvio
/// dell'applicazione.
pub fn show<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    reveal(app)
}

/// Comunica al plugin la posizione attuale dell'icona senza attendere un
/// evento del mouse e la restituisce.
fn report_position<R: Runtime>(app: &AppHandle<R>) -> Option<(TrayIconId, Rect)> {
    let found = icon(app);
    if let Some((id, rect)) = &found {
        on_tray_event(
            app,
            &TrayIconEvent::Move {
                id: id.clone(),
                // Il plugin legge soltanto `rect`, che la barra riporta in
                // pixel fisici: la posizione del cursore, qui quella
                // dell'icona, e il fattore di scala non contano.
                position: rect.position.to_physical::<f64>(1.0),
                rect: *rect,
            },
        );
    }
    found
}

/// L'icona della barra con il suo rettangolo attuale, in pixel fisici.
fn icon<R: Runtime>(app: &AppHandle<R>) -> Option<(TrayIconId, Rect)> {
    let tray = app.tray_by_id(ID)?;
    let rect = tray.rect().ok().flatten()?;
    Some((tray.id().clone(), rect))
}

fn toggle<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    match popover::release(app)? {
        Toggle::Show => reveal(app),
        Toggle::Hide => popover::find(app)?.hide(),
    }
}

/// Chiede di mostrare il popover sotto l'icona (AD-069).
///
/// La finestra è alta quanto il suo contenuto, e il contenuto può essere
/// cambiato mentre era nascosta: la webview, nascosta, riceve la vista nuova ma
/// non rifà il layout finché la finestra non è visibile. L'apertura le chiede
/// dunque di misurare la scheda adesso — e la mostra quando arriva la misura
/// ([`popover::measured`], [`present`]) — così non si vede mai com'era l'ultima
/// volta. Se la misura non arriva entro [`popover::MEASURE_GRACE`] — la pagina
/// non è ancora caricata, per esempio — il popover si mostra com'è
/// ([`popover::given_up`]).
fn reveal<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let popover = popover::find(app)?;
    // Un popover che si apre mostra dati freschi: il daemon è osservato
    // subito e la webview, appena mostrata, ricarica i telefoni.
    if let Some(monitor) = app.try_state::<Arc<Monitor>>() {
        monitor.wake();
    }
    // Un clic sull'icona mentre un'apertura aspetta la misura non apre una
    // seconda attesa: la finestra si mostra una volta sola.
    if popover::begin_opening(app) {
        if popover.eval(popover::MEASURE).is_err() {
            return popover::given_up(app);
        }
        let handle = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(popover::MEASURE_GRACE);
            // Le finestre si toccano dal thread dell'interfaccia.
            let opener = handle.clone();
            let shown = handle.run_on_main_thread(move || report(popover::given_up(&opener)));
            if let Err(error) = shown {
                eprintln!("totum-desktop: {error}");
            }
        });
    }
    Ok(())
}

/// Mostra il popover sotto l'icona e gli dà il focus, con l'altezza che ha:
/// è ciò che fa un'apertura quando la misura è arrivata o non arriva più.
pub(crate) fn present<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let popover = popover::find(app)?;
    place(app, &popover)?;
    popover.show()?;
    popover.set_focus()?;
    popover.emit(super::WINDOW_SHOWN_EVENT, ())
}

/// Tiene il popover sotto l'icona, con la misura che ha adesso: si chiama
/// all'apertura e quando la finestra cambia altezza mentre è visibile.
pub(crate) fn place<R: Runtime>(
    app: &AppHandle<R>,
    popover: &WebviewWindow<R>,
) -> tauri::Result<()> {
    let reported = report_position(app);
    // Se la barra non ha ancora una posizione da dare al plugin, il popover
    // resta dove si trova.
    let placed = popover.move_window_constrained(Position::TrayCenter);
    if let (Ok(()), Some((_, rect))) = (placed, reported) {
        let _ = clear_of_icon(popover, rect);
    }
    Ok(())
}

/// Tiene il popover sotto l'icona. Quando sopra l'icona non c'è spazio, il
/// plugin appoggia il bordo superiore del popover sul bordo superiore
/// dell'icona: è ciò che accade su macOS, dove la barra dei menu copre il bordo
/// superiore dello schermo e nasconderebbe l'intestazione del popover. Il
/// popover scende allora fino al bordo inferiore dell'icona; se il plugin lo ha
/// già messo sotto l'icona, non cambia nulla.
fn clear_of_icon<R: Runtime>(popover: &WebviewWindow<R>, icon: Rect) -> tauri::Result<()> {
    let top = popover.outer_position()?;
    let icon_top = icon.position.to_physical::<i32>(1.0);
    if top.y >= icon_top.y {
        let height = icon.size.to_physical::<i32>(1.0).height;
        popover.set_position(PhysicalPosition::new(top.x, icon_top.y + height))?;
    }
    Ok(())
}

// Le callback del menu e della barra non hanno un chiamante a cui restituire
// un errore: viene diagnosticato sullo standard error.
fn report(result: tauri::Result<()>) {
    if let Err(error) = result {
        eprintln!("totum-desktop: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::{TEMPLATE, TEMPLATE_SIZE};

    #[test]
    fn the_template_has_one_rgba_pixel_for_each_point_of_the_icon() {
        assert_eq!(TEMPLATE.len(), (TEMPLATE_SIZE * TEMPLATE_SIZE * 4) as usize);
    }

    /// L'alfa del pixel `x`, `y` del template.
    fn alpha(x: u32, y: u32) -> u8 {
        TEMPLATE[((y * TEMPLATE_SIZE + x) * 4 + 3) as usize]
    }

    #[test]
    fn the_template_is_black_and_leaves_the_colour_to_the_system() {
        // Un'immagine template porta soltanto la forma — l'adesivo di
        // `aspect::sticker` ne legge il contorno da qui —: ogni pixel è nero
        // e al sistema conta soltanto il suo alfa.
        for pixel in TEMPLATE.chunks_exact(4) {
            assert_eq!(&pixel[..3], &[0, 0, 0]);
        }
    }

    #[test]
    fn the_template_is_the_mascot_with_the_eyes_as_holes() {
        // Il corpo occupa 36 dei 44 pixel, al centro: fuori è trasparente.
        for (x, y) in [
            (0, 0),
            (43, 0),
            (0, 43),
            (43, 43),
            (22, 0),
            (0, 22),
            (43, 22),
        ] {
            assert_eq!(alpha(x, y), 0, "{x},{y}");
        }
        // Dentro è pieno: fra gli occhi, sotto e sopra di loro, ai lati.
        for (x, y) in [(22, 19), (22, 31), (22, 12), (9, 22), (34, 22)] {
            assert_eq!(alpha(x, y), 255, "{x},{y}");
        }
        // Gli occhi sono buchi, che lasciano vedere la barra: un rettangolo di
        // tre pixel per sei, al centro di ciascuno.
        for columns in [15..=17, 26..=28] {
            for y in 16..=21 {
                for x in columns.clone() {
                    assert_eq!(alpha(x, y), 0, "{x},{y}");
                }
            }
        }
    }
}
