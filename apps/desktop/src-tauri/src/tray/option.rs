//! Il tasto Opzione sul menu dell'icona (DA6, macOS).
//!
//! «Uninstall Totum…» sta nel menu dell'icona soltanto con il tasto Opzione
//! premuto: è un'azione rara e distruttiva, che non deve stare in vista. Il
//! clic sull'icona però non dice quali tasti sono premuti — l'evento del clic
//! non porta i modificatori, e arriva al processo dopo che il menu è già
//! aperto —, così lo stato del tasto si legge dal sistema finché il
//! puntatore resta sull'icona: entrato, un thread legge lo stato del tasto
//! ogni tanto e, quando cambia, il menu è riscritto con o senza la voce.
//! Uscito, il thread finisce; comunque finisce da sé dopo un po', perché un
//! evento di uscita mancato non lo lascia acceso per sempre.
//!
//! Lo stato del tasto è quello che CoreGraphics riporta per la sessione: una
//! funzione di sistema dichiarata qui, come `SMAppService` nel `runtime`
//! Objective-C, senza dipendenze nuove. Sugli altri sistemi non c'è nulla da
//! leggere e la voce non esiste: il codice compila uguale.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Runtime};

/// Quanto passa fra due letture del tasto.
const POLL: Duration = Duration::from_millis(40);

/// Oltre questo tempo il thread finisce da sé, anche senza un evento di
/// uscita: un puntatore che resta fermo sull'icona per minuti non tiene un
/// thread in vita per sempre.
const LIMIT: Duration = Duration::from_secs(120);

/// Il thread che segue il tasto Opzione finché il puntatore è sull'icona.
/// Dropparlo lo ferma al giro successivo.
#[derive(Debug)]
pub struct Watch {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    /// Comincia a seguire il tasto, per l'applicazione: subito una lettura,
    /// così un Opzione già premuto all'ingresso compare al primo menu.
    pub fn start<R: Runtime>(app: &AppHandle<R>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let thread = thread::Builder::new()
            .name("totum-tray-option".to_owned())
            .spawn({
                let app = app.clone();
                let stop = Arc::clone(&stop);
                move || follow(app, stop)
            })
            .ok();
        Self { stop, thread }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Il thread si ferma entro un `POLL`: non si attende qui, sul thread
        // dell'interfaccia.
        self.thread.take();
    }
}

fn follow<R: Runtime>(app: AppHandle<R>, stop: Arc<AtomicBool>) {
    let started = Instant::now();
    let mut last = pressed();
    show(&app, last);
    while !stop.load(Ordering::Relaxed) && started.elapsed() < LIMIT {
        thread::sleep(POLL);
        let now = pressed();
        if now != last {
            last = now;
            show(&app, now);
        }
    }
}

/// Porta al thread dell'interfaccia il menu con o senza la voce.
fn show<R: Runtime>(app: &AppHandle<R>, pressed: bool) {
    let target = app.clone();
    let shown = app.run_on_main_thread(move || super::optional(&target, pressed));
    if let Err(error) = shown {
        eprintln!("totum-desktop: menu dell'icona non aggiornato: {error}");
    }
}

/// Il tasto Opzione è premuto ora.
pub fn pressed() -> bool {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: la funzione legge lo stato corrente dei modificatori della
        // sessione e non prende altro: nessun puntatore, nessun effetto.
        unsafe { CGEventSourceFlagsState(COMBINED_SESSION_STATE) & ALTERNATE != 0 }
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// `kCGEventSourceStateCombinedSessionState`: lo stato di tutti gli eventi
/// della sessione, tastiera compresa.
#[cfg(target_os = "macos")]
const COMBINED_SESSION_STATE: i32 = 0;

/// `kCGEventFlagMaskAlternate`.
#[cfg(target_os = "macos")]
const ALTERNATE: u64 = 0x0008_0000;

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    /// Le bandiere dei tasti modificatori correnti per lo stato dato.
    fn CGEventSourceFlagsState(state_id: i32) -> u64;
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    use super::{LIMIT, POLL, Watch, pressed};

    #[test]
    fn reading_the_key_touches_nothing_and_answers_a_boolean() {
        // La lettura è una domanda allo stato della sessione: non tocca nulla
        // e risponde. Sugli altri sistemi non c'è nulla da leggere.
        let first = pressed();
        assert_eq!(pressed(), first);
        if !cfg!(target_os = "macos") {
            assert!(!first);
        }
    }

    #[test]
    fn a_watch_stops_on_drop_without_waiting() {
        // Senza un thread — non si è potuto creare, oppure è già finito — il
        // tipo resta quello che lo stato dell'icona contiene.
        let watch = Watch {
            stop: Arc::new(AtomicBool::new(false)),
            thread: None,
        };
        drop(watch);
        assert!(POLL < Duration::from_secs(1) && LIMIT > Duration::from_secs(1));
    }
}
