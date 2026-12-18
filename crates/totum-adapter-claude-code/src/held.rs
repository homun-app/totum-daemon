//! Richieste di approvazione trattenute fino al collegamento della sessione
//! (M7-C1, `docs/plans/mvp-m7-c1-permission-held.md`).
//!
//! Una `PermissionRequest` di un'esecuzione che non può ancora ricevere una
//! decisione non si chiude subito: cornice e connessione restano qui finché
//! l'hub collega la sessione, e comunque non oltre la trattenuta. Rilasciare
//! una richiesta chiude la sua connessione senza decisione, e l'hook ricade
//! sul dialogo nativo di Claude Code come prima di M7-C1.
//!
//! Il modulo non decide nulla: non conosce la tabella delle sessioni né
//! l'hub. Chi lo usa decide che cosa trattenere, che cosa pubblicare e che
//! cosa scartare; qui restano l'ordine di arrivo, il limite e le scadenze.

use std::collections::{HashSet, VecDeque};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use totum_contract::ids::SessionId;

use crate::signal::RequestFrame;

/// Al più richieste trattenute: oltre il limite si scarta la più vecchia,
/// chiudendone la connessione.
pub(crate) const MAX_HELD_PERMISSIONS: usize = 16;

/// Una richiesta di approvazione in attesa del collegamento della sessione.
#[derive(Debug)]
pub(crate) struct Held {
    /// La cornice della richiesta, con l'azione già validata.
    pub(crate) frame: RequestFrame,
    /// La connessione dell'hook, ancora aperta.
    pub(crate) stream: UnixStream,
    /// L'istante di arrivo: da qui contano la trattenuta e la decisione.
    pub(crate) arrived: Instant,
    /// Millisecondi Unix dell'arrivo: da qui conta `expires_at_unix_ms`.
    pub(crate) arrived_unix_ms: u64,
    /// L'identificativo che l'avviso di discovery deve nominare, finché non è
    /// partito; `None` quando l'avviso non è dovuto o è già partito.
    pub(crate) hint: Option<SessionId>,
}

impl Held {
    /// La scadenza della trattenuta di questa richiesta.
    fn deadline(&self, timeout: Duration) -> Option<Instant> {
        self.arrived.checked_add(timeout)
    }
}

/// Le richieste trattenute, nell'ordine di arrivo.
#[derive(Debug)]
pub(crate) struct HeldPermissions {
    entries: VecDeque<Held>,
    timeout: Duration,
    /// Le esecuzioni già avvisate dopo l'ultima discovery: un avviso per
    /// esecuzione e per passaggio, anche con richieste parallele.
    hinted: HashSet<(String, u32)>,
}

impl HeldPermissions {
    pub(crate) fn new(timeout: Duration) -> Self {
        Self {
            entries: VecDeque::new(),
            timeout,
            hinted: HashSet::new(),
        }
    }

    /// Trattiene una richiesta. Oltre [`MAX_HELD_PERMISSIONS`] la più
    /// vecchia si scarta: la sua connessione si chiude senza decisione.
    pub(crate) fn note(&mut self, held: Held) {
        self.entries.push_back(held);
        while self.entries.len() > MAX_HELD_PERMISSIONS {
            self.entries.pop_front();
        }
    }

    /// Le richieste di un'esecuzione, nell'ordine di arrivo, rimosse
    /// dall'elenco: chi le prende le pubblica o le scarta.
    pub(crate) fn take_execution(&mut self, cc_session_id: &str, pid: u32) -> Vec<Held> {
        self.split(cc_session_id, pid)
    }

    /// Scarta le richieste di un'esecuzione: le connessioni si chiudono senza
    /// decisione.
    pub(crate) fn drop_execution(&mut self, cc_session_id: &str, pid: u32) {
        let _ = self.split(cc_session_id, pid);
    }

    /// Scarta le richieste delle esecuzioni che non possono più essere
    /// collegate. È l'elaborazione di una discovery, che chiude anche il
    /// passaggio degli avvisi: un'esecuzione ancora trattenuta può essere
    /// avvisata di nuovo dopo questa chiamata.
    pub(crate) fn retain_attachable(&mut self, may_attach: impl Fn(&str, u32) -> bool) {
        self.hinted.clear();
        let mut kept = VecDeque::with_capacity(self.entries.len());
        for held in self.entries.drain(..) {
            if may_attach(&held.frame.session_id, held.frame.pid) {
                kept.push_back(held);
            }
        }
        self.entries = kept;
    }

    /// Scarta le richieste la cui trattenuta è scaduta a `now`.
    pub(crate) fn expire(&mut self, now: Instant) {
        let timeout = self.timeout;
        self.entries.retain(|held| {
            held.deadline(timeout)
                .is_some_and(|deadline| deadline > now)
        });
    }

    /// Tempo che manca alla scadenza della trattenuta più urgente; `None`
    /// senza richieste trattenute.
    pub(crate) fn time_to_next_deadline(&self) -> Option<Duration> {
        self.entries
            .iter()
            .filter_map(|held| held.deadline(self.timeout))
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
            .min()
    }

    /// Gli identificativi degli avvisi ancora dovuti, senza ripetizioni e
    /// nell'ordine di arrivo: da qui non sono più dovuti. Un'esecuzione è
    /// avvisata una volta per passaggio, anche con richieste parallele.
    pub(crate) fn take_hints(&mut self) -> Vec<SessionId> {
        let mut ids: Vec<SessionId> = Vec::new();
        for held in &mut self.entries {
            if let Some(id) = held.hint.take() {
                let key = (held.frame.session_id.clone(), held.frame.pid);
                if self.hinted.insert(key) && !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        ids
    }

    /// Separa le richieste di un'esecuzione dalle altre e le restituisce
    /// nell'ordine di arrivo.
    fn split(&mut self, cc_session_id: &str, pid: u32) -> Vec<Held> {
        let mut taken = Vec::new();
        let mut kept = VecDeque::with_capacity(self.entries.len());
        for held in self.entries.drain(..) {
            if held.frame.session_id == cc_session_id && held.frame.pid == pid {
                taken.push(held);
            } else {
                kept.push_back(held);
            }
        }
        self.entries = kept;
        taken
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use totum_contract::surface_b::ActionDigest;

    use crate::signal::{FRAME_VERSION, PERMISSION_REQUEST, RequestAction};

    const S1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";
    const S2: &str = "5d1e8f3a-2b4c-4d6e-8f0a-3c5e7a9b1d02";
    const DIGEST: &str = "fef624c22d0aff5a51a7d5e4fa2771016cc2149e8ab40c452409d9ad45f3c1b5";
    const TIMEOUT: Duration = Duration::from_millis(60_000);

    fn entry(session: &str, pid: u32, hint: Option<SessionId>) -> Held {
        let (stream, _peer) = UnixStream::pair().expect("pair");
        Held {
            frame: RequestFrame {
                v: FRAME_VERSION,
                event: PERMISSION_REQUEST.to_owned(),
                session_id: session.to_owned(),
                pid,
                cwd: "/t/root".to_owned(),
                action: RequestAction {
                    description: "Bash: printf totum-m7c1 > effect.txt".to_owned(),
                    digest: ActionDigest::new(DIGEST).expect("impronta"),
                },
            },
            stream,
            arrived: Instant::now(),
            arrived_unix_ms: 1_796_398_588_002,
            hint,
        }
    }

    fn session(id: &str) -> SessionId {
        SessionId::new(id).expect("sessione")
    }

    #[test]
    fn the_oldest_is_discarded_beyond_the_limit() {
        let mut held = HeldPermissions::new(TIMEOUT);
        for index in 1..=MAX_HELD_PERMISSIONS {
            held.note(entry(S1, index as u32, None));
        }
        assert_eq!(held.entries.len(), MAX_HELD_PERMISSIONS);
        // La più vecchia è quella arrivata per prima.
        held.note(entry(S2, 4242, None));
        assert_eq!(held.entries.len(), MAX_HELD_PERMISSIONS);
        assert!(
            held.take_execution(S1, 1).is_empty(),
            "la più vecchia è scartata"
        );
        assert_eq!(held.take_execution(S2, 4242).len(), 1);
        assert_eq!(held.take_execution(S1, 2).len(), 1, "le altre restano");
    }

    #[test]
    fn the_requests_of_an_execution_are_taken_in_arrival_order() {
        let mut held = HeldPermissions::new(TIMEOUT);
        held.note(entry(S1, 1, None));
        held.note(entry(S2, 2, None));
        held.note(entry(S1, 1, None));
        let taken = held.take_execution(S1, 1);
        assert_eq!(taken.len(), 2);
        assert_eq!(taken[0].frame.session_id, S1);
        assert_eq!(taken[1].frame.session_id, S1);
        // Il PID distingue due esecuzioni della stessa conversazione.
        assert_eq!(held.entries.len(), 1);
        assert_eq!(held.take_execution(S2, 2).len(), 1);
        assert_eq!(held.entries.len(), 0);
    }

    #[test]
    fn a_dropped_execution_closes_its_requests_and_keeps_the_others() {
        let mut held = HeldPermissions::new(TIMEOUT);
        held.note(entry(S1, 1, None));
        held.note(entry(S2, 2, None));
        held.drop_execution(S1, 1);
        assert_eq!(held.entries.len(), 1);
        assert!(held.take_execution(S1, 1).is_empty());
        assert_eq!(held.take_execution(S2, 2).len(), 1);
    }

    #[test]
    fn only_the_executions_that_may_still_attach_are_kept() {
        let mut held = HeldPermissions::new(TIMEOUT);
        held.note(entry(S1, 1, None));
        held.note(entry(S2, 2, None));
        held.retain_attachable(|cc_session_id, pid| cc_session_id == S1 && pid == 1);
        assert_eq!(held.entries.len(), 1);
        assert_eq!(held.take_execution(S1, 1).len(), 1);
        assert!(held.take_execution(S2, 2).is_empty());
    }

    #[test]
    fn a_hold_expires_from_its_arrival() {
        let mut held = HeldPermissions::new(Duration::from_millis(1_000));
        let arrived = Instant::now();
        let mut first = entry(S1, 1, None);
        first.arrived = arrived;
        let mut second = entry(S2, 2, None);
        second.arrived = arrived + Duration::from_millis(500);
        held.note(first);
        held.note(second);
        // Prima della scadenza della prima: restano entrambe.
        held.expire(arrived + Duration::from_millis(999));
        assert_eq!(held.entries.len(), 2);
        // Alla scadenza della prima: la seconda resta.
        held.expire(arrived + Duration::from_millis(1_000));
        assert_eq!(held.entries.len(), 1);
        assert!(held.take_execution(S1, 1).is_empty());
        assert_eq!(held.take_execution(S2, 2).len(), 1);
    }

    #[test]
    fn the_next_deadline_is_the_most_urgent_hold() {
        let mut held = HeldPermissions::new(Duration::from_millis(1_000));
        assert!(held.time_to_next_deadline().is_none());
        let arrived = Instant::now();
        let mut first = entry(S1, 1, None);
        first.arrived = arrived;
        let mut second = entry(S2, 2, None);
        second.arrived = arrived + Duration::from_millis(500);
        held.note(first);
        held.note(second);
        let left = held.time_to_next_deadline().expect("una trattenuta");
        assert!(left <= Duration::from_millis(1_000), "{left:?}");
    }

    #[test]
    fn a_parallel_request_does_not_repeat_the_hint_in_the_same_pass() {
        let mut held = HeldPermissions::new(TIMEOUT);
        held.note(entry(S1, 1, Some(session(S1))));
        assert_eq!(held.take_hints(), vec![session(S1)]);
        // Una richiesta parallela della stessa esecuzione arriva dopo il
        // primo avviso, nello stesso passaggio: non ne produce un secondo.
        held.note(entry(S1, 1, Some(session(S1))));
        assert!(held.take_hints().is_empty());
        // La discovery chiude il passaggio: un nuovo avviso è dovuto.
        held.retain_attachable(|_, _| true);
        held.note(entry(S1, 1, Some(session(S1))));
        assert_eq!(held.take_hints(), vec![session(S1)]);
    }

    #[test]
    fn the_hints_are_due_once_each_and_without_repeats() {
        let mut held = HeldPermissions::new(TIMEOUT);
        // Due richieste della stessa esecuzione e una di un'altra.
        held.note(entry(S1, 1, Some(session(S1))));
        held.note(entry(S1, 1, Some(session(S1))));
        held.note(entry(S2, 2, Some(session(S2))));
        assert_eq!(held.take_hints(), vec![session(S1), session(S2)]);
        // Un avviso non si ripete.
        assert!(held.take_hints().is_empty());
        // Una richiesta senza avviso dovuto non ne produce.
        held.note(entry(S1, 3, None));
        assert!(held.take_hints().is_empty());
        assert_eq!(held.entries.len(), 4);
    }
}
