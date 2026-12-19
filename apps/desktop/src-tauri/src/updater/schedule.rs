//! Quando fare il controllo automatico (DA7d).
//!
//! Trenta secondi dopo l'avvio, se l'ultimo controllo risale a più di 24 ore o
//! non c'è mai stato; poi ogni 24 ore dal controllo riuscito. Riaprire
//! l'applicazione dieci volte al giorno non fa dieci controlli, perché
//! l'istante dell'ultimo controllo riuscito sta in `settings.json`. Tre eccezioni:
//!
//! - un aggiornamento trovato da un controllo e non installato si cerca di
//!   nuovo **subito** al lancio: i byte del pacchetto stavano in memoria e sono
//!   andati persi alla chiusura;
//! - un controllo tentato e non riuscito si rifà dopo un'ora, non dopo
//!   ventiquattro: la rete può essere tornata, e fallire non costa nulla;
//! - un orologio riportato indietro non rimanda il controllo: una data di
//!   ultimo controllo nel futuro vale come mai fatto.
//!
//! [`delay`] è pura: l'attesa in millisecondi da un istante dato.

/// Quanto passa dall'avvio al primo controllo automatico.
pub(crate) const FIRST_CHECK_DELAY: u64 = 30_000;

/// Quanto passa fra due controlli automatici riusciti.
pub(crate) const CHECK_INTERVAL: u64 = 86_400_000;

/// Quanto passa prima di ritentare un controllo che non è riuscito.
pub(crate) const RETRY_DELAY: u64 = 3_600_000;

/// Ciò che decide l'attesa, letto al momento di decidere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Moment {
    /// Quando è partita questa esecuzione dell'applicazione.
    pub launched_at_ms: u64,
    pub now_ms: u64,
    /// Quando è cominciato l'ultimo controllo di questa esecuzione, riuscito o no.
    pub attempted_ms: Option<u64>,
    /// Quando è riuscito l'ultimo controllo, anche in un'esecuzione precedente.
    pub last_check_ms: Option<u64>,
    /// Un controllo aveva trovato un aggiornamento che non risulta installato.
    pub pending: bool,
}

/// Quanto attendere il prossimo controllo automatico, in millisecondi da
/// `now_ms`.
pub(crate) fn delay(moment: &Moment) -> u64 {
    let now = moment.now_ms;
    // Anche un tentativo datato nel futuro — l'orologio è stato riportato
    // indietro dopo — vale come non fatto.
    let attempted = moment.attempted_ms.filter(|attempted| *attempted <= now);
    // Subito: l'aggiornamento trovato e non installato, prima di qualunque
    // controllo di questa esecuzione. Dopo, vale il ritmo di sempre, altrimenti
    // un pacchetto pronto si cercherebbe senza fine.
    if moment.pending && attempted.is_none() {
        return 0;
    }
    // Un controllo tentato senza che poi ne riesca uno: dopo l'attesa breve.
    if let Some(attempted) = attempted
        && moment.last_check_ms.is_none_or(|last| last < attempted)
    {
        return remaining(attempted.saturating_add(RETRY_DELAY), now);
    }
    // Una data nel futuro è un orologio riportato indietro: vale come mai fatto.
    match moment.last_check_ms.filter(|last| *last <= now) {
        Some(last) if now - last < CHECK_INTERVAL => {
            remaining(last.saturating_add(CHECK_INTERVAL), now)
        }
        _ => remaining(moment.launched_at_ms.saturating_add(FIRST_CHECK_DELAY), now),
    }
}

fn remaining(at: u64, now: u64) -> u64 {
    at.saturating_sub(now)
}

#[cfg(test)]
mod tests {
    use super::{CHECK_INTERVAL, FIRST_CHECK_DELAY, Moment, RETRY_DELAY, delay};

    const SECOND: u64 = 1_000;
    const MINUTE: u64 = 60 * SECOND;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;

    fn moment(launched_at_ms: u64, now_ms: u64) -> Moment {
        Moment {
            launched_at_ms,
            now_ms,
            attempted_ms: None,
            last_check_ms: None,
            pending: false,
        }
    }

    #[test]
    fn the_delays_are_those_of_the_specification() {
        assert_eq!(FIRST_CHECK_DELAY, 30 * SECOND);
        assert_eq!(CHECK_INTERVAL, DAY);
        assert_eq!(RETRY_DELAY, HOUR);
    }

    #[test]
    fn a_first_check_comes_thirty_seconds_after_the_launch() {
        // Mai controllato: trenta secondi dall'avvio, non dal momento in cui
        // lo si calcola.
        assert_eq!(delay(&moment(0, 0)), 30_000);
        assert_eq!(delay(&moment(0, 10_000)), 20_000);
        assert_eq!(delay(&moment(1_000_000, 1_020_000)), 10_000);
        // Trenta secondi già passati: subito.
        assert_eq!(delay(&moment(0, 30_000)), 0);
        assert_eq!(delay(&moment(0, 5 * MINUTE)), 0);
        // Controllato più di ventiquattro ore fa: come mai fatto.
        let mut old = moment(0, 0);
        old.last_check_ms = Some(0);
        old.now_ms = DAY + 5 * MINUTE;
        old.launched_at_ms = DAY;
        assert_eq!(delay(&old), 0);
        old.now_ms = DAY + 10 * SECOND;
        assert_eq!(delay(&old), 20_000);
    }

    #[test]
    fn a_recent_check_is_not_repeated() {
        // Riaperta dieci volte al giorno: ogni avvio attende la scadenza
        // dell'ultimo controllo, che sta nel documento.
        for opened_at in [10, 11, 12, 13, 14, 15, 16, 17, 18, 19] {
            let last = 9 * HOUR;
            let mut recent = moment(opened_at * HOUR, opened_at * HOUR + 20_000);
            recent.last_check_ms = Some(last);
            assert_eq!(delay(&recent), DAY + last - (opened_at * HOUR + 20_000));
        }
        // Un controllo di un minuto fa: fra ventitré ore e cinquantanove minuti.
        let mut recent = moment(0, 0);
        recent.launched_at_ms = MINUTE;
        recent.now_ms = 2 * MINUTE;
        recent.last_check_ms = Some(MINUTE);
        assert_eq!(delay(&recent), DAY - MINUTE);
    }

    #[test]
    fn an_update_found_and_not_installed_is_looked_for_again_at_launch() {
        let mut pending = moment(0, 5_000);
        pending.pending = true;
        assert_eq!(delay(&pending), 0);
        // Anche con un controllo recente: il pacchetto va scaricato di nuovo.
        pending.last_check_ms = Some(4_000);
        assert_eq!(delay(&pending), 0);
        // Dopo quel controllo vale il ritmo di sempre: un pacchetto pronto non
        // si cerca di nuovo finché non scade.
        pending.attempted_ms = Some(5_000);
        pending.last_check_ms = Some(5_000);
        assert_eq!(delay(&pending), DAY);
    }

    #[test]
    fn a_check_that_did_not_succeed_is_tried_again_after_an_hour() {
        let mut failed = moment(0, 0);
        failed.attempted_ms = Some(30_000);
        failed.now_ms = 30_000 + 10 * MINUTE;
        assert_eq!(delay(&failed), RETRY_DELAY - 10 * MINUTE);
        failed.now_ms = 30_000 + 2 * HOUR;
        assert_eq!(delay(&failed), 0);
        // Con un controllo riuscito dopo il tentativo vale il ritmo lungo.
        failed.last_check_ms = Some(45_000);
        assert_eq!(delay(&failed), DAY + 45_000 - (30_000 + 2 * HOUR));
        // Riuscito prima e fallito dopo: l'attesa breve dal tentativo.
        failed.last_check_ms = Some(10_000);
        assert_eq!(delay(&failed), 0);
    }

    #[test]
    fn a_clock_moved_back_does_not_postpone_the_check() {
        // L'ultimo controllo datato nel futuro, per un orologio riportato
        // indietro: vale come mai fatto.
        let mut back = moment(0, 1_000);
        back.last_check_ms = Some(1_000 + 3 * DAY);
        assert_eq!(delay(&back), 29_000);
        // Un tentativo datato nel futuro vale come non fatto: trenta secondi
        // dall'avvio, non un'ora da allora.
        back.attempted_ms = Some(1_000 + HOUR);
        assert_eq!(delay(&back), 29_000);
    }
}
