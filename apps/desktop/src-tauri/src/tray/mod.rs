//! L'icona nella barra dei menu: il clic sinistro mostra o nasconde il popover,
//! il clic destro apre il menu «Open Totum» / «Settings…» / «Quit Totum». Ha
//! tre aspetti — normale, attesa e fermo — scelti dalla vista del daemon
//! ([`aspect`]) e ridisegnati soltanto quando cambiano ([`refresh`]).
//!
//! Da DA2 «Open Totum» apre la finestra Connections. Da DA4 «Settings…» apre la
//! stessa finestra sulla pagina delle impostazioni, e le voci si riscrivono
//! nella lingua dell'interfaccia quando cambia ([`relabel`]). «Quit Totum»
//! chiude soltanto l'applicazione, come in DA1: il daemon non viene toccato e
//! continua a funzionare.

mod aspect;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tauri::Emitter;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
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
const MENU_SETTINGS: &str = "settings";
const MENU_QUIT: &str = "quit";

/// Immagine template monocromatica, nera su trasparente: su macOS il sistema
/// la ricolora in base al tema della barra dei menu.
///
/// È RGBA grezzo, come lo scrive `scripts/make-icons.mjs`: tauri legge i PNG
/// soltanto con la feature `image-png`, che l'applicazione non accende.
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

/// Crea l'icona nella barra dei menu con il suo menu.
pub fn create<R: Runtime>(app: &mut App<R>, labels: Labels) -> tauri::Result<()> {
    let menu = menu(app, &labels)?;

    let builder = TrayIconBuilder::with_id(ID)
        .menu(&menu)
        // Il clic sinistro è del popover: il menu resta al clic destro.
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            // La finestra Connections: «Open Totum» apre l'applicazione.
            MENU_OPEN => report(connections::show(app)),
            // La stessa finestra sulle impostazioni.
            MENU_SETTINGS => report(connections::show_page(app, connections::Page::Settings)),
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

/// Il menu dell'icona, nella lingua dell'interfaccia.
fn menu<R: Runtime, M: Manager<R>>(app: &M, labels: &Labels) -> tauri::Result<Menu<R>> {
    let open = MenuItem::with_id(app, MENU_OPEN, &labels.menu.open, true, None::<&str>)?;
    let settings = MenuItem::with_id(
        app,
        MENU_SETTINGS,
        &labels.menu.settings,
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, MENU_QUIT, &labels.menu.quit, true, None::<&str>)?;
    Menu::with_items(app, &[&open, &settings, &quit])
}

/// Riscrive il menu dell'icona con i testi dati: si chiama quando la lingua
/// dell'interfaccia cambia. Le voci mantengono il loro identificativo, quindi
/// il menu continua a fare ciò che faceva.
pub fn relabel<R: Runtime>(app: &AppHandle<R>, labels: &Labels) {
    let Some(tray) = app.tray_by_id(ID) else {
        return;
    };
    if let Err(error) = menu(app, labels).and_then(|next| tray.set_menu(Some(next))) {
        eprintln!("totum-desktop: {error}");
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

/// Mostra il popover sotto l'icona e gli dà il focus.
fn reveal<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let reported = report_position(app);
    let popover = popover::find(app)?;
    // Se la barra non ha ancora una posizione da dare al plugin, il popover
    // resta dove si trova.
    let placed = popover.move_window_constrained(Position::TrayCenter);
    if let (Ok(()), Some((_, rect))) = (placed, reported) {
        let _ = clear_of_icon(&popover, rect);
    }
    // Un popover che si apre mostra dati freschi: il daemon è osservato
    // subito e la webview, appena mostrata, ricarica i telefoni.
    if let Some(monitor) = app.try_state::<Arc<Monitor>>() {
        monitor.wake();
    }
    popover.show()?;
    popover.set_focus()?;
    popover.emit(super::WINDOW_SHOWN_EVENT, ())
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
}
