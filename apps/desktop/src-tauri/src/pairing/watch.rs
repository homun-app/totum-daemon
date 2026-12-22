//! Il thread che segue la finestra di pairing (DA3).
//!
//! Finché la finestra `pairing` dell'applicazione è aperta, un thread interroga
//! `pairingStatus` ogni [`POLL`] e applica ogni risposta al [`Tracker`]: la
//! vista nuova è emessa soltanto sui cambiamenti, con l'evento
//! [`STATUS_EVENT`], e la webview non fa polling.
//!
//! A ogni cambiamento il processo fa ciò che gli spetta: l'icona della barra
//! riprende il suo aspetto, un telefono che aspetta la conferma è notificato se
//! la finestra non ha il focus e, quando la finestra si conclude, le finestre
//! ricaricano i controller — un'associazione può essere stata scritta.
//!
//! Da AD-070 una finestra aperta non blocca mai: [`Watcher::open`] su un
//! `alreadyOpen` riprende la finestra che questo processo già segue — quello
//! che il daemon ha aperto è la stessa — e [`Watcher::replace`] annulla dal
//! computer la finestra orfana e ne apre una nuova.
//!
//! Il ciclo è [`follow`]: una funzione pura rispetto al thread — prende un
//! passo che interroga e uno che annuncia — così le prove lo percorrono senza
//! Tauri e senza attendere.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use tauri::{AppHandle, Emitter};
use totum_contract::surface_a::{PairingReason, PairingStatusReport};

use super::qr;
use super::view::{Change, Poll, Tracker};
use super::{PairingOpenedView, PairingView, PollError, window};
use crate::daemon::DaemonError;
use crate::notifications;
use crate::tray;

/// Evento con la vista nuova della finestra, emesso soltanto quando cambia.
pub const STATUS_EVENT: &str = "pairing-status";

/// Evento con cui le finestre ricaricano i controller: la finestra di pairing
/// si è conclusa e un'associazione può essere stata scritta.
pub const CONTROLLERS_EVENT: &str = "controllers-changed";

/// Quanto passa fra due osservazioni della finestra: la stessa cadenza della
/// console di `totum pair`.
pub const POLL: Duration = Duration::from_millis(500);

/// La finestra di pairing seguita dall'applicazione.
///
/// Una sola alla volta: [`Watcher::open`] la sostituisce, [`Watcher::resume`]
/// riprende a seguirla quando la finestra torna visibile e [`Watcher::halt`]
/// sospende l'osservazione senza perderla, perché il daemon la tiene aperta
/// fino alla scadenza.
pub struct Watcher {
    app: AppHandle,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// La finestra seguita: viva, sospesa oppure appena conclusa.
    tracker: Option<Tracker>,
    /// La finestra com'è stata aperta, finché il tracker la segue: chi la
    /// chiede di nuovo riceve questa (AD-070).
    opened: Option<PairingOpenedView>,
    /// Quale thread è quello corrente: un thread superato non pubblica più.
    generation: u64,
    running: bool,
    /// Il canale che risveglia il thread; lo chiude chi lo ferma.
    wake: Option<Sender<()>>,
}

impl Watcher {
    pub fn new(app: AppHandle) -> Self {
        Self {
            app,
            state: Mutex::new(State::default()),
        }
    }

    /// Apre la finestra sul daemon, la disegna e comincia a seguirla.
    ///
    /// Su una finestra in ascolto il daemon restituisce la stessa (AD-070):
    /// è un codice nuovo per chi la chiede e lo stesso per chi la vede. Su
    /// una che aspetta la conferma o è in commit rifiuta con `alreadyOpen`;
    /// se è quella che questo processo segue, la riprende — la vista di prima
    /// e il thread di osservazione —, altrimenti il rifiuto arriva alla webview,
    /// che offre di annullarla ([`Self::replace`]).
    pub fn open(self: &Arc<Self>) -> Result<PairingOpenedView, DaemonError> {
        let opened = match super::open() {
            Ok(opened) => opened,
            Err(DaemonError::Pairing {
                reason: PairingReason::AlreadyOpen,
                detail,
            }) => {
                let report = super::status().ok();
                if let Some(view) = self.followed(report.as_ref()) {
                    self.resume();
                    return Ok(view);
                }
                return Err(DaemonError::Pairing {
                    reason: PairingReason::AlreadyOpen,
                    detail,
                });
            }
            Err(error) => return Err(error),
        };
        let drawing = qr::svg(&opened.qr)
            .map_err(|_| DaemonError::internal("il QR del pairing non è generabile"))?;
        let view = PairingOpenedView::new(&opened, drawing);
        let tracker = Tracker::new(opened.pairing_id.clone(), opened.expires_at_ms);
        {
            let mut state = locked(&self.state);
            state.tracker = Some(tracker);
            state.opened = Some(view.clone());
            state.generation += 1;
            state.running = true;
        }
        self.spawn();
        Ok(view)
    }

    /// Annulla dal computer la finestra che il daemon tiene — orfana di questa
    /// applicazione, o una la cui conferma l'utente non vuole dare — e apre
    /// una finestra nuova (AD-070): `cancelPairing`, poi `openPairing`. In
    /// commit l'annullamento non può nulla e l'apertura resta rifiutata: lo
    /// dice l'errore che arriva. Il tracker di prima non pubblica più nulla.
    pub fn replace(self: &Arc<Self>) -> Result<PairingOpenedView, DaemonError> {
        {
            let mut state = locked(&self.state);
            state.generation += 1;
            state.running = false;
            state.wake.take();
        }
        super::cancel()?;
        self.open()
    }

    /// La finestra che il daemon ha aperta, se è quella che questo processo
    /// segue e non è conclusa: la vista di prima, da riprendere.
    fn followed(&self, report: Option<&PairingStatusReport>) -> Option<PairingOpenedView> {
        let report = report?;
        let state = locked(&self.state);
        let tracker = state.tracker.as_ref()?;
        if tracker.is_terminal() || report.pairing_id.as_deref() != Some(tracker.pairing_id()) {
            return None;
        }
        state.opened.clone()
    }

    /// L'ultima vista della finestra, anche dopo che si è conclusa.
    pub fn current(&self) -> Option<PairingView> {
        locked(&self.state)
            .tracker
            .as_ref()
            .map(|tracker| tracker.view().clone())
    }

    /// Un telefono aspetta la conferma, o la conferma è in scrittura, e il
    /// thread lo sta vedendo: è ciò che accende l'attesa nell'icona.
    pub fn confirming(&self) -> bool {
        let state = locked(&self.state);
        state.running
            && state
                .tracker
                .as_ref()
                .is_some_and(|tracker| tracker.view().is_deciding())
    }

    /// Riprende a seguire la finestra sospesa, se non è conclusa.
    pub fn resume(self: &Arc<Self>) {
        let resume = {
            let mut state = locked(&self.state);
            let resumable = state
                .tracker
                .as_ref()
                .is_some_and(|tracker| !tracker.is_terminal());
            if resumable && !state.running {
                state.generation += 1;
                state.running = true;
                true
            } else {
                false
            }
        };
        if resume {
            self.spawn();
        }
    }

    /// Sospende l'osservazione: la finestra resta dove era e si riprende con
    /// [`Self::resume`].
    pub fn halt(&self) {
        let mut state = locked(&self.state);
        state.running = false;
        state.wake.take();
    }

    /// La finestra dell'applicazione si chiude: l'osservazione si sospende e,
    /// se un telefono aspettava la conferma, l'identificativo restituito è
    /// quello da rifiutare — chiudere equivale a «Decline».
    pub fn closing(&self) -> Option<String> {
        let mut state = locked(&self.state);
        state.running = false;
        state.wake.take();
        state.tracker.as_mut()?.declined()
    }

    fn spawn(self: &Arc<Self>) {
        let (wake, inbox) = mpsc::channel();
        let generation = {
            let mut state = locked(&self.state);
            state.wake = Some(wake);
            state.generation
        };
        let watcher = Arc::clone(self);
        let spawned = thread::Builder::new()
            .name("totum-pairing".to_owned())
            .spawn(move || {
                let app = watcher.app.clone();
                let step = move || {
                    // Fermarsi prima di interrogare, e non pubblicare una
                    // risposta arrivata dopo la sospensione.
                    if !watcher.alive(generation) {
                        return Step::Stop;
                    }
                    let outcome = super::status();
                    if !watcher.alive(generation) {
                        return Step::Stop;
                    }
                    match watcher.step(generation, outcome) {
                        Some(change) => Step::Changed(Box::new(change)),
                        None => Step::Continue,
                    }
                };
                follow(&inbox, POLL, step, |change| announce(&app, change))
            });
        if spawned.is_err() {
            let mut state = locked(&self.state);
            state.running = false;
            state.wake.take();
        }
    }

    fn alive(&self, generation: u64) -> bool {
        let state = locked(&self.state);
        state.generation == generation && state.running
    }

    /// Un'osservazione del thread: la vista nuova soltanto se è cambiata, e
    /// soltanto se il thread è ancora quello corrente.
    fn step(
        &self,
        generation: u64,
        outcome: Result<PairingStatusReport, PollError>,
    ) -> Option<Change> {
        let mut state = locked(&self.state);
        if state.generation != generation || !state.running {
            return None;
        }
        let tracker = state.tracker.as_mut()?;
        let poll = match &outcome {
            Ok(report) => Poll::Report(report),
            Err(error) => {
                // Un canale che non risponde si vede nel registro: un guasto
                // passeggero smette da solo, uno che dura chiude la finestra.
                eprintln!("totum-desktop: stato del pairing non letto: {error}");
                if error.daemon_gone() {
                    Poll::Gone
                } else {
                    Poll::Failed
                }
            }
        };
        let change = tracker.poll(poll);
        if change
            .as_ref()
            .is_some_and(|change| change.next.is_terminal())
        {
            state.running = false;
        }
        change
    }
}

/// Ciò che un passo del ciclo ha fatto.
enum Step {
    /// Nulla è cambiato.
    Continue,
    /// La vista è cambiata.
    Changed(Box<Change>),
    /// Il thread non è più quello corrente.
    Stop,
}

/// Il ciclo di osservazione: un passo, l'annuncio di ciò che è cambiato, poi
/// l'attesa del prossimo — o del risveglio, o della fine, quando il canale si
/// chiude. Si ferma quando la finestra si conclude oppure quando il passo dice
/// che il thread non è più corrente.
fn follow(
    inbox: &Receiver<()>,
    pace: Duration,
    mut step: impl FnMut() -> Step,
    mut announce: impl FnMut(&Change),
) {
    loop {
        match step() {
            Step::Stop => return,
            Step::Continue => {}
            Step::Changed(change) => {
                announce(&change);
                if change.next.is_terminal() {
                    return;
                }
            }
        }
        match inbox.recv_timeout(pace) {
            Ok(()) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Una vista nuova: l'evento alla webview, poi ciò che il processo fa da sé.
fn announce(app: &AppHandle, change: &Change) {
    if let Err(error) = app.emit(STATUS_EVENT, &change.next) {
        eprintln!("totum-desktop: {error}");
    }
    let focused = window::focused(app);
    if let Some(notice) = notifications::on_pairing_change(&change.previous, &change.next, focused)
    {
        notifications::show(app, &notice);
    }
    tray::refresh(app);
    if change.next.is_terminal() {
        if let Err(error) = app.emit(CONTROLLERS_EVENT, ()) {
            eprintln!("totum-desktop: {error}");
        }
        // AD-072: una cerimonia conclusa libera il riavvio del daemon che
        // l'identificativo di build stava aspettando.
        crate::daemon::build::supervise(app);
    }
}

// Le callback del thread non hanno un chiamante a cui restituire un errore: un
// lock avvelenato da un altro thread si usa lo stesso.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::Mutex;
    use std::sync::mpsc;
    use std::time::Duration;

    use totum_contract::surface_a::{PairingPhase, PairingReason};

    use super::{CONTROLLERS_EVENT, POLL, STATUS_EVENT, Step, follow};
    use crate::pairing::view::{EndPhase, PairingView, Poll, Tracker};

    const ID: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";

    /// Il passo reale, senza canale: il tracker e un copione di risposte.
    fn scripted(script: Vec<PairingPhase>) -> impl FnMut() -> Step {
        let mut tracker = Tracker::new(ID, 1_765_450_000_000);
        let mut script = script.into_iter();
        move || {
            let Some(phase) = script.next() else {
                return Step::Stop;
            };
            let report = totum_contract::surface_a::PairingStatusReport {
                phase,
                pairing_id: Some(ID.to_owned()),
                expires_at_ms: Some(1_765_450_000_000),
                pending: None,
                reason: (phase == PairingPhase::Expired).then_some(PairingReason::Expired),
                conflict: None,
            };
            tracker
                .poll(Poll::Report(&report))
                .map_or(Step::Continue, |change| Step::Changed(Box::new(change)))
        }
    }

    #[test]
    fn the_pace_and_the_events_are_those_of_the_specification() {
        assert_eq!(POLL, Duration::from_millis(500));
        assert_eq!(STATUS_EVENT, "pairing-status");
        assert_eq!(CONTROLLERS_EVENT, "controllers-changed");
    }

    #[test]
    fn the_loop_announces_only_the_changes_and_stops_at_the_end() {
        let (_wake, inbox) = mpsc::channel();
        let announced = Mutex::new(Vec::new());
        follow(
            &inbox,
            Duration::ZERO,
            scripted(vec![
                PairingPhase::Listening,
                PairingPhase::Listening,
                PairingPhase::Expired,
                PairingPhase::Listening,
            ]),
            |change| announced.lock().expect("elenco").push(change.next.clone()),
        );
        let announced = announced.into_inner().expect("elenco");
        // Due rapporti in ascolto non sono cambiamenti; la scadenza sì, e lì
        // il ciclo finisce: il quarto rapporto non viene mai interrogato.
        assert_eq!(announced.len(), 1, "{announced:?}");
        assert_eq!(
            announced[0],
            PairingView::Ended {
                phase: EndPhase::Expired,
                reason: Some(PairingReason::Expired),
                name: None,
                conflict: None,
            }
        );
    }

    #[test]
    fn the_loop_ends_when_the_one_who_follows_suspends_it() {
        let (wake, inbox) = mpsc::channel();
        let mut wake = Some(wake);
        let polls = Cell::new(0);
        follow(
            &inbox,
            Duration::from_millis(1),
            || {
                polls.set(polls.get() + 1);
                // Al terzo passo chi seguiva la finestra la sospende: il
                // canale si chiude e il ciclo esce all'attesa successiva.
                if polls.get() == 3 {
                    drop(wake.take());
                }
                Step::Continue
            },
            |_| panic!("nessun cambiamento da annunciare"),
        );
        assert_eq!(polls.get(), 3, "nessun passo dopo la sospensione");
    }

    #[test]
    fn the_loop_stops_at_once_when_the_thread_is_no_longer_current() {
        let (_wake, inbox) = mpsc::channel();
        let mut polls = 0;
        follow(
            &inbox,
            Duration::ZERO,
            || {
                polls += 1;
                Step::Stop
            },
            |_| panic!("nessun cambiamento da annunciare"),
        );
        assert_eq!(polls, 1);
    }
}
