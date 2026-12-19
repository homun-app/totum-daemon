//! Il popover: la finestra che l'icona della barra dei menu mostra e nasconde
//! e che, all'occorrenza, perde il focus.
//!
//! È 380 di larghezza in `tauri.conf.json`, trasparente e senza decorazioni
//! (AD-069): la finestra è la scheda della bozza, con i suoi angoli, e la
//! scheda la disegna la webview; l'ombra è [`shadow`].
//!
//! L'altezza è quella del contenuto, come nella bozza — dove il popover da
//! fermo è basso e quello pieno arriva a 616 —: la webview misura la scheda e lo
//! dice al processo con `popover_fit` ([`fit`]), che porta la finestra a
//! quell'altezza entro lo schermo. L'apertura ([`Opening`]) aspetta quella
//! misura — la webview la fa appena l'icona chiede di mostrare il popover,
//! perché il contenuto può essere cambiato mentre era nascosto — e se non
//! arriva entro [`MEASURE_GRACE`] mostra la finestra com'è.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tauri::{AppHandle, LogicalSize, Manager, Runtime, WebviewWindow};

/// Etichetta della finestra in `tauri.conf.json` e nella capability.
pub const LABEL: &str = "popover";

/// La larghezza del popover, quella della scheda della bozza: non cambia con
/// il contenuto.
pub const WIDTH: f64 = 380.0;

/// L'altezza minima: l'intestazione e le azioni di fondo, e poco altro.
pub const MIN_HEIGHT: f64 = 120.0;

/// Quanto lo spazio sotto l'icona lasciare ai bordi dello schermo: l'aria
/// attorno al popover.
const SCREEN_MARGIN: f64 = 24.0;

/// Quanto aspetta l'apertura del popover la misura della webview prima di
/// mostrare la finestra com'è.
pub const MEASURE_GRACE: Duration = Duration::from_millis(120);

/// Lo script con cui il processo chiede alla webview di misurare la scheda
/// adesso — sull'evento `totum:measure` — prima di mostrare la finestra.
pub const MEASURE: &str = "window.dispatchEvent(new Event('totum:measure'));";

/// Un'apertura del popover che aspetta la misura della webview.
///
/// Il primo che la chiede prende l'attesa ([`Opening::begin`]); la misura, o
/// la scadenza dell'attesa, la chiude ([`Opening::take`]) e mostra la finestra
/// una volta sola. Un clic sull'icona mentre l'apertura aspetta non apre una
/// seconda attesa.
#[derive(Default)]
pub struct Opening(AtomicBool);

impl Opening {
    /// Prende l'attesa: falso se un'altra apertura la sta già aspettando.
    pub fn begin(&self) -> bool {
        !self.0.swap(true, Ordering::SeqCst)
    }

    /// Chiude l'attesa, se c'era: vero a chi mostra la finestra.
    pub fn take(&self) -> bool {
        self.0.swap(false, Ordering::SeqCst)
    }
}

/// L'altezza della finestra per un contenuto alto `height` con `available`
/// pixel di spazio sotto l'icona: il contenuto, non sotto [`MIN_HEIGHT`] e non
/// oltre lo spazio; niente per un'altezza che non è un numero.
pub fn fitted(height: f64, available: f64) -> Option<f64> {
    if height.is_finite() && height > 0.0 {
        Some(height.clamp(MIN_HEIGHT, available.max(MIN_HEIGHT)))
    } else {
        None
    }
}

/// Lo spazio per il popover sullo schermo dov'è la finestra: l'altezza
/// dell'area di lavoro, meno l'aria attorno. Senza un monitor noto resta
/// l'altezza della finestra com'è.
fn available<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<Option<f64>> {
    let Some(monitor) = window.current_monitor()? else {
        return Ok(None);
    };
    let scale = monitor.scale_factor();
    let height = monitor.work_area().size.to_logical::<f64>(scale).height;
    Ok(Some((height - SCREEN_MARGIN).max(MIN_HEIGHT)))
}

/// Porta la finestra del popover all'altezza del contenuto che la webview ha
/// misurato, entro lo spazio dello schermo; oltre, la scheda scorre da dentro.
/// Una finestra visibile resta sotto l'icona e dentro lo schermo.
pub fn fit<R: Runtime>(app: &AppHandle<R>, height: f64) -> tauri::Result<()> {
    let window = find(app)?;
    let scale = window.scale_factor()?;
    let current = window.inner_size()?.to_logical::<f64>(scale).height;
    let limit = available(&window)?.unwrap_or(current);
    let Some(wanted) = fitted(height, limit) else {
        return Ok(());
    };
    if (wanted - current).abs() > 0.5 {
        window.set_size(LogicalSize::new(WIDTH, wanted))?;
        if window.is_visible()? {
            crate::tray::place(app, &window)?;
        }
    }
    Ok(())
}

/// La webview ha misurato la scheda: porta la finestra alla sua altezza e, se
/// un'apertura aspettava la misura, mostra il popover.
pub fn measured<R: Runtime>(app: &AppHandle<R>, height: f64) -> tauri::Result<()> {
    fit(app, height)?;
    if take(app) {
        crate::tray::present(app)?;
    }
    Ok(())
}

/// L'attesa della misura è scaduta: se un'apertura aspetta ancora, mostra il
/// popover com'è.
pub fn given_up<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    if take(app) {
        crate::tray::present(app)?;
    }
    Ok(())
}

/// Un'apertura aspetta la misura della webview: la prima; le altre no. Senza
/// lo stato in app non c'è nulla da aspettare.
pub(crate) fn begin_opening<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.try_state::<Opening>()
        .is_none_or(|opening| opening.begin())
}

/// Chiude l'attesa di un'apertura, se c'è: vero a chi mostra la finestra.
/// Senza lo stato in app non si aspetta nessuno.
fn take<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.try_state::<Opening>()
        .is_none_or(|opening| opening.take())
}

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

/// L'ombra del popover, quella che il sistema disegna attorno alla scheda
/// (AD-069).
///
/// La finestra è trasparente e senza decorazioni: è la scheda della webview —
/// coi suoi angoli di 14 — a dirne la forma, e fuori da lei si vede il
/// desktop. Su macOS una finestra senza barra del titolo nasce senza ombra, e
/// `shadow` di `tauri.conf.json` sa soltanto toglierla: qui il processo gliela
/// rimette, prima che la finestra si mostri. Il sistema la calcola dalla parte
/// opaca del contenuto e la disegna fuori dalla finestra, dove non intercetta
/// alcun clic; la segue quando il contenuto cambia.
///
/// Altrove non c'è un'ombra che segua la forma: su Windows quella di una
/// finestra senza decorazioni è il rettangolo della finestra, con il suo filetto
/// — ragione per cui in configurazione è spenta —, su Linux non è prevista. La
/// scheda resta con i soli angoli.
pub fn shadow<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<()> {
    #[cfg(target_os = "macos")]
    {
        window.set_shadow(true)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        MEASURE, MEASURE_GRACE, MIN_HEIGHT, Opening, PRESS_GRACE, Toggle, WIDTH, fitted,
        open_at_press, toggle,
    };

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

    #[test]
    fn the_height_is_the_one_of_the_content_within_the_screen() {
        // AD-069: la finestra è alta quanto il contenuto, entro lo spazio
        // sotto l'icona; sotto un minimo non scende.
        assert_eq!(fitted(309.0, 900.0), Some(309.0));
        assert_eq!(fitted(616.0, 900.0), Some(616.0));
        assert_eq!(fitted(900.0, 600.0), Some(600.0));
        assert_eq!(fitted(40.0, 600.0), Some(MIN_HEIGHT));
        // Uno spazio più piccolo del minimo non la stringe sotto il minimo.
        assert_eq!(fitted(40.0, 50.0), Some(MIN_HEIGHT));
        assert_eq!(fitted(900.0, 50.0), Some(MIN_HEIGHT));
        // Un'altezza che non è un numero non dice nulla.
        assert_eq!(fitted(f64::NAN, 600.0), None);
        assert_eq!(fitted(f64::INFINITY, 600.0), None);
        assert_eq!(fitted(0.0, 600.0), None);
        assert_eq!(fitted(-5.0, 600.0), None);
    }

    #[test]
    fn the_opening_waits_for_the_measure_once() {
        let opening = Opening::default();
        // La prima apertura prende l'attesa; una seconda, prima che finisca, no.
        assert!(opening.begin());
        assert!(!opening.begin());
        // La misura — o la scadenza — la chiude, e mostra la finestra una volta.
        assert!(opening.take());
        assert!(!opening.take());
        // Dopo, un'apertura nuova aspetta di nuovo.
        assert!(opening.begin());
        assert!(opening.take());
    }

    #[test]
    fn the_measure_is_asked_on_the_event_the_webview_listens_to() {
        // La webview misura la scheda sull'evento `totum:measure`
        // (`src/popover/fit.ts`): il nome è lo stesso da entrambe le parti.
        assert!(MEASURE.contains("new Event('totum:measure')"));
        // La grazia è breve: è il ritardo dell'apertura quando la pagina non risponde.
        assert!(MEASURE_GRACE < Duration::from_secs(1));
        // La larghezza è quella della scheda della bozza.
        assert_eq!(WIDTH, 380.0);
    }
}
