//! Il popover: la finestra che l'icona della barra dei menu mostra e nasconde
//! e che, all'occorrenza, perde il focus.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, Runtime, WebviewWindow};

/// Etichetta della finestra in `tauri.conf.json` e nella capability.
pub const LABEL: &str = "popover";

/// Quanto prima di una pressione sull'icona una perdita di focus è ancora
/// attribuita alla pressione stessa.
///
/// Se è la pressione a far perdere il focus al popover, la perdita avviene
/// mentre il sistema smista lo stesso evento del mouse: la separano dalla
/// pressione millisecondi, non il tempo di un clic.
const PRESS_GRACE: Duration = Duration::from_millis(100);

/// Ciò che un clic sull'icona fa al popover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggle {
    Show,
    Hide,
}

/// Ciò che il processo ricorda fra un evento e l'altro del popover.
///
/// Premere l'icona può far perdere il focus al popover, che si nasconde prima
/// che arrivi il rilascio del pulsante: senza questa memoria il secondo clic
/// leggerebbe «nascosto» e riaprirebbe ciò che l'utente vuole chiudere.
#[derive(Default)]
pub struct Memory {
    /// Quando l'icona è stata premuta l'ultima volta.
    pressed: Mutex<Option<Instant>>,
    /// Quando il popover è stato nascosto l'ultima volta perché ha perso il
    /// focus.
    unfocused: Mutex<Option<Instant>>,
}

impl Memory {
    /// Segnala una pressione sull'icona.
    fn record_press(&self) {
        *locked(&self.pressed) = Some(Instant::now());
    }

    /// La pressione che il rilascio consuma.
    fn take_press(&self) -> Option<Instant> {
        locked(&self.pressed).take()
    }

    /// Quando il popover ha perso il focus l'ultima volta.
    fn last_unfocus(&self) -> Option<Instant> {
        *locked(&self.unfocused)
    }

    /// Segnala che il popover ha perso il focus.
    fn record_unfocus(&self) {
        *locked(&self.unfocused) = Some(Instant::now());
    }
}

/// Le callback del popover non hanno un chiamante a cui restituire un errore:
/// un lock avvelenato da un altro thread si usa lo stesso.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Decide se il popover era aperto quando l'icona è stata premuta: lo era se
/// è ancora visibile oppure se ha perso il focus per la pressione stessa,
/// cioè da [`PRESS_GRACE`] prima della pressione in poi.
pub fn open_at_press(visible: bool, pressed: Option<Instant>, unfocused: Option<Instant>) -> bool {
    visible
        || match (pressed, unfocused) {
            (Some(pressed), Some(unfocused)) => unfocused + PRESS_GRACE >= pressed,
            _ => false,
        }
}

/// Decide ciò che il rilascio dell'icona fa al popover: chiude quello che era
/// aperto alla pressione, apre tutti gli altri.
pub fn toggle(open_at_press: bool) -> Toggle {
    if open_at_press {
        Toggle::Hide
    } else {
        Toggle::Show
    }
}

/// Segnala che l'icona è stata premuta.
pub fn press<R: Runtime>(app: &AppHandle<R>) {
    if let Some(memory) = app.try_state::<Memory>() {
        memory.record_press();
    }
}

/// Decide ciò che il rilascio dell'icona fa al popover.
pub fn release<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Toggle> {
    let memory = app.try_state::<Memory>();
    let (pressed, unfocused) = match memory.as_deref() {
        Some(memory) => (memory.take_press(), memory.last_unfocus()),
        None => (None, None),
    };
    let visible = find(app)?.is_visible()?;
    Ok(toggle(open_at_press(visible, pressed, unfocused)))
}

/// Nasconde il popover quando perde il focus e lo ricorda, perché la perdita
/// può essere opera della pressione sull'icona.
pub fn unfocus<R: Runtime>(app: &AppHandle<R>, window: &tauri::Window<R>) {
    let _ = window.hide();
    if let Some(memory) = app.try_state::<Memory>() {
        memory.record_unfocus();
    }
}

/// Trova il popover dell'applicazione.
pub fn find<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<WebviewWindow<R>> {
    app.get_webview_window(LABEL)
        .ok_or(tauri::Error::WindowNotFound)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{PRESS_GRACE, Toggle, open_at_press, toggle};

    const A_WHILE: Duration = Duration::from_secs(60);

    fn just_before(instant: Instant) -> Instant {
        instant - PRESS_GRACE / 2
    }

    fn well_before(instant: Instant) -> Instant {
        instant - PRESS_GRACE - A_WHILE
    }

    #[test]
    fn a_popover_open_at_press_hides_and_a_closed_one_shows() {
        assert_eq!(toggle(true), Toggle::Hide);
        assert_eq!(toggle(false), Toggle::Show);
    }

    #[test]
    fn a_visible_popover_is_open_whatever_happened_before() {
        let now = Instant::now();
        assert!(open_at_press(true, Some(now), Some(well_before(now))));
        assert!(open_at_press(true, None, None));
    }

    #[test]
    fn a_popover_that_lost_focus_during_the_press_is_still_open() {
        let pressed = Instant::now();
        for unfocused in [just_before(pressed), pressed, pressed + A_WHILE] {
            assert!(open_at_press(false, Some(pressed), Some(unfocused)));
        }
    }

    #[test]
    fn a_popover_closed_earlier_by_a_click_outside_stays_closed() {
        let pressed = Instant::now();
        let unfocused = Some(well_before(pressed));
        assert!(!open_at_press(false, Some(pressed), unfocused));
    }

    #[test]
    fn without_a_press_the_visibility_alone_decides() {
        let unfocused = Some(Instant::now());
        assert!(!open_at_press(false, None, unfocused));
        assert!(!open_at_press(false, None, None));
    }

    #[test]
    fn a_press_without_any_loss_of_focus_reads_the_visibility() {
        let pressed = Some(Instant::now());
        assert!(!open_at_press(false, pressed, None));
    }
}
