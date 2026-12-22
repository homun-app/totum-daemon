//! La finestra di pairing verso la webview (DA3): ciò che il processo Rust
//! mostra di una finestra di pairing del daemon, in tipi serializzabili in
//! `camelCase` e indipendenti dal contratto di lavoro.
//!
//! La vista nasce dai documenti della superficie A — [`PairingView`] da un
//! `pairingStatusReport` — e porta soltanto ciò che il daemon espone. Il
//! telefono che ha aspettato la conferma resta nominato anche dopo, quando il
//! rapporto non lo porta più: «<nome> is connected» ha bisogno del nome.
//!
//! Da AD-070 una finestra conclusa per conflitto — il telefono porta la chiave
//! di una voce già attiva — nomina quella voce ([`ConflictView`]): il foglio
//! offre «Revoke and pair again».
//!
//! [`Tracker`] segue una finestra aperta dall'applicazione: è la funzione pura
//! con cui il thread di osservazione emette soltanto sui cambiamenti, riconosce
//! una finestra che non c'è più e conta le osservazioni fallite.

use serde::Serialize;
use totum_contract::surface_a::{
    PairingConflict, PairingPending, PairingPhase, PairingReason, PairingStatusReport,
};

/// Quante osservazioni consecutive possono fallire prima che la finestra si
/// dia per persa: sei, cioè tre secondi di canale muto.
pub const MAX_FAILURES: u32 = 6;

/// Come si è chiusa una finestra senza associazione.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum EndPhase {
    /// Scaduta senza che un telefono concludesse la cerimonia.
    Expired,
    /// Annullata: dal rifiuto locale, dal telefono o per i tentativi esauriti.
    Cancelled,
    /// Il commit o il servizio è fallito.
    Failed,
    /// La finestra non c'è più sul daemon e la sua conclusione non è stata
    /// osservata: il processo è stato riavviato oppure ha smesso di rispondere.
    Interrupted,
}

/// Il telefono che aspetta la conferma locale.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingView {
    pub name: String,
    /// Impronta della chiave del controller, 16 esadecimali.
    pub fingerprint: String,
    /// Codice di verifica di otto cifre, senza spazi.
    pub code: String,
    /// Identificativo che la voce avrà nel registro.
    pub controller_id: String,
}

impl From<&PairingPending> for PendingView {
    fn from(pending: &PairingPending) -> Self {
        Self {
            name: pending.name.clone(),
            fingerprint: pending.fingerprint.clone(),
            code: pending.code.clone(),
            controller_id: pending.controller_id.clone(),
        }
    }
}

/// Il telefono già attivo che porta la stessa chiave di quello che si stava
/// associando (AD-070): la finestra è finita senza associazione e il foglio
/// offre di revocarlo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictView {
    /// Identificativo della voce nel registro.
    pub controller_id: String,
    /// Nome della voce.
    pub name: String,
}

impl From<&PairingConflict> for ConflictView {
    fn from(conflict: &PairingConflict) -> Self {
        Self {
            controller_id: conflict.controller_id.clone(),
            name: conflict.name.clone(),
        }
    }
}

/// La finestra di pairing come la mostra l'applicazione.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PairingView {
    /// Il daemon attende il telefono: il QR e il codice breve sono quelli
    /// restituiti dall'apertura.
    Listening {
        pairing_id: String,
        expires_at_ms: u64,
    },
    /// Un telefono aspetta la conferma locale.
    AwaitingConfirmation {
        pairing_id: String,
        expires_at_ms: u64,
        pending: PendingView,
    },
    /// La conferma è data e l'associazione si sta scrivendo.
    Committing {
        pairing_id: String,
        /// Il telefono confermato, se la finestra lo ha visto in attesa.
        name: Option<String>,
    },
    /// L'associazione è scritta.
    Confirmed {
        pairing_id: String,
        name: Option<String>,
    },
    /// La finestra si è chiusa senza associazione.
    Ended {
        phase: EndPhase,
        reason: Option<PairingReason>,
        /// L'ultimo telefono che ha aspettato la conferma.
        name: Option<String>,
        /// La voce attiva con la stessa chiave del telefono (AD-070), soltanto
        /// con `reason: "alreadyPaired"`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conflict: Option<ConflictView>,
    },
}

impl PairingView {
    /// La finestra non cambia più: l'associazione è scritta oppure non ci sarà.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Confirmed { .. } | Self::Ended { .. })
    }

    /// Un telefono aspetta la conferma, o la conferma è in scrittura: è ciò
    /// che accende l'attesa nell'icona della barra.
    pub fn is_deciding(&self) -> bool {
        matches!(
            self,
            Self::AwaitingConfirmation { .. } | Self::Committing { .. }
        )
    }

    fn expires_at_ms(&self) -> Option<u64> {
        match self {
            Self::Listening { expires_at_ms, .. }
            | Self::AwaitingConfirmation { expires_at_ms, .. } => Some(*expires_at_ms),
            _ => None,
        }
    }
}

/// `48120937` diventa `4812 0937`: i codici e le impronte si leggono a gruppi
/// di quattro. È la stessa forma della webview.
pub fn grouped(value: &str) -> String {
    let mut grouped = String::with_capacity(value.len() + value.len() / 4);
    for (index, character) in value.chars().enumerate() {
        if index > 0 && index % 4 == 0 {
            grouped.push(' ');
        }
        grouped.push(character);
    }
    grouped
}

/// Un'osservazione della finestra.
pub enum Poll<'a> {
    Report(&'a PairingStatusReport),
    /// Il canale non ha risposto: può essere un guasto passeggero.
    Failed,
    /// Il daemon non c'è più, oppure il servizio non risponde: la finestra non
    /// esiste più.
    Gone,
}

/// Una vista nuova con quella che lascia.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub previous: PairingView,
    pub next: PairingView,
}

/// Segue la finestra di pairing aperta dall'applicazione.
///
/// La finestra è quella con l'identificativo dell'apertura: un rapporto di
/// un'altra finestra, o nessuna finestra, significa che la sua conclusione non
/// sarà mai osservata. Le osservazioni fallite si contano: oltre
/// [`MAX_FAILURES`] consecutive la finestra si dà per persa, senza inventare
/// un esito.
#[derive(Debug)]
pub struct Tracker {
    pairing_id: String,
    /// L'ultimo telefono che ha aspettato la conferma.
    name: Option<String>,
    view: PairingView,
    failures: u32,
}

impl Tracker {
    /// La finestra appena aperta è in ascolto.
    pub fn new(pairing_id: impl Into<String>, expires_at_ms: u64) -> Self {
        let pairing_id = pairing_id.into();
        Self {
            pairing_id: pairing_id.clone(),
            name: None,
            view: PairingView::Listening {
                pairing_id,
                expires_at_ms,
            },
            failures: 0,
        }
    }

    pub fn view(&self) -> &PairingView {
        &self.view
    }

    /// L'identificativo della finestra seguita.
    pub fn pairing_id(&self) -> &str {
        &self.pairing_id
    }

    pub fn is_terminal(&self) -> bool {
        self.view.is_terminal()
    }

    /// La finestra da rifiutare, se un telefono sta aspettando la conferma:
    /// chiudere la finestra dell'applicazione equivale a «Decline».
    pub fn awaiting(&self) -> Option<&str> {
        matches!(self.view, PairingView::AwaitingConfirmation { .. })
            .then_some(self.pairing_id.as_str())
    }

    /// Un'osservazione della finestra: la vista nuova soltanto se è cambiata.
    pub fn poll(&mut self, poll: Poll<'_>) -> Option<Change> {
        // Una finestra conclusa non dice più nulla, qualunque cosa arrivi.
        if self.view.is_terminal() {
            return None;
        }
        let report = match poll {
            Poll::Gone => return self.end(EndPhase::Interrupted, None, None),
            Poll::Failed => {
                self.failures += 1;
                return if self.failures >= MAX_FAILURES {
                    self.end(EndPhase::Interrupted, None, None)
                } else {
                    None
                };
            }
            Poll::Report(report) => report,
        };
        self.failures = 0;
        // Un'altra finestra, o nessuna: la conclusione di questa non si vedrà.
        if report.pairing_id.as_deref() != Some(self.pairing_id.as_str())
            || report.phase == PairingPhase::Inactive
        {
            return self.end(EndPhase::Interrupted, None, None);
        }
        // Un rapporto senza scadenza non ne inventa una: vale quella nota.
        let expires_at_ms = report
            .expires_at_ms
            .or(self.view.expires_at_ms())
            .unwrap_or(0);
        let pairing_id = self.pairing_id.clone();
        let name = self.name.clone();
        let next = match report.phase {
            PairingPhase::Listening => PairingView::Listening {
                pairing_id,
                expires_at_ms,
            },
            PairingPhase::AwaitingConfirmation => {
                // Il contratto vuole il controller in questa fase; senza, il
                // rapporto non dice nulla di nuovo.
                let Some(pending) = &report.pending else {
                    return None;
                };
                self.name = Some(pending.name.clone());
                PairingView::AwaitingConfirmation {
                    pairing_id,
                    expires_at_ms,
                    pending: PendingView::from(pending),
                }
            }
            PairingPhase::Committing => PairingView::Committing { pairing_id, name },
            PairingPhase::Confirmed => PairingView::Confirmed { pairing_id, name },
            PairingPhase::Cancelled => return self.end(EndPhase::Cancelled, report.reason, None),
            // Il conflitto con una voce attiva (AD-070) nomina la voce: il
            // telefono lo sa dal motivo, il computer dalla vista.
            PairingPhase::Failed => {
                return self.end(EndPhase::Failed, report.reason, report.conflict.as_ref());
            }
            PairingPhase::Expired => return self.end(EndPhase::Expired, report.reason, None),
            PairingPhase::Inactive => return self.end(EndPhase::Interrupted, None, None),
        };
        self.replace(next)
    }

    /// La finestra dell'applicazione si chiude mentre un telefono aspetta:
    /// chiudere equivale a «Decline». La vista lo dice subito e l'identificativo
    /// restituito è quello del rifiuto da consegnare al daemon; se nessun
    /// telefono aspetta non c'è nulla da rifiutare.
    pub fn declined(&mut self) -> Option<String> {
        let pairing_id = self.awaiting()?.to_owned();
        let _ = self.end(
            EndPhase::Cancelled,
            Some(PairingReason::LocalConfirmation),
            None,
        );
        Some(pairing_id)
    }

    fn end(
        &mut self,
        phase: EndPhase,
        reason: Option<PairingReason>,
        conflict: Option<&PairingConflict>,
    ) -> Option<Change> {
        // Il conflitto viaggia soltanto col motivo che lo porta: un rapporto
        // che lo nomina senza `alreadyPaired` non lo fa vedere.
        let conflict = match reason {
            Some(PairingReason::AlreadyPaired) => conflict.map(ConflictView::from),
            _ => None,
        };
        self.replace(PairingView::Ended {
            phase,
            reason,
            name: self.name.clone(),
            conflict,
        })
    }

    fn replace(&mut self, next: PairingView) -> Option<Change> {
        if next == self.view {
            return None;
        }
        let previous = std::mem::replace(&mut self.view, next.clone());
        Some(Change { previous, next })
    }
}

#[cfg(test)]
mod tests {
    use totum_contract::surface_a::{
        PairingConflict, PairingPending, PairingPhase, PairingReason, PairingStatusReport,
    };

    use super::{
        ConflictView, EndPhase, MAX_FAILURES, PairingView, PendingView, Poll, Tracker, grouped,
    };

    const ID: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
    const EXPIRES: u64 = 1_765_450_000_000;

    fn pending() -> PairingPending {
        PairingPending {
            code: "48120937".to_owned(),
            name: "Pixel 8".to_owned(),
            fingerprint: "0123456789abcdef".to_owned(),
            controller_id: "1f2e3d4c5b6a79881f2e3d4c5b6a7988".to_owned(),
        }
    }

    fn report(
        phase: PairingPhase,
        pairing_id: Option<&str>,
        pending: Option<PairingPending>,
        reason: Option<PairingReason>,
    ) -> PairingStatusReport {
        PairingStatusReport {
            phase,
            pairing_id: pairing_id.map(str::to_owned),
            expires_at_ms: pairing_id.map(|_| EXPIRES),
            pending,
            reason,
            conflict: None,
        }
    }

    fn listening() -> PairingStatusReport {
        report(PairingPhase::Listening, Some(ID), None, None)
    }

    fn listening_view() -> PairingView {
        PairingView::Listening {
            pairing_id: ID.to_owned(),
            expires_at_ms: EXPIRES,
        }
    }

    fn awaiting() -> PairingStatusReport {
        report(
            PairingPhase::AwaitingConfirmation,
            Some(ID),
            Some(pending()),
            None,
        )
    }

    #[test]
    fn a_report_becomes_the_view_of_its_phase() {
        let mut tracker = Tracker::new(ID, EXPIRES);
        assert_eq!(tracker.view(), &listening_view());
        // La stessa fase non è un cambiamento.
        assert_eq!(tracker.poll(Poll::Report(&listening())), None);
        assert!(!tracker.view().is_terminal());
        assert!(!tracker.view().is_deciding());

        let change = tracker
            .poll(Poll::Report(&awaiting()))
            .expect("il telefono è arrivato");
        assert_eq!(change.previous, listening_view());
        assert_eq!(
            change.next,
            PairingView::AwaitingConfirmation {
                pairing_id: ID.to_owned(),
                expires_at_ms: EXPIRES,
                pending: PendingView {
                    name: "Pixel 8".to_owned(),
                    fingerprint: "0123456789abcdef".to_owned(),
                    code: "48120937".to_owned(),
                    controller_id: "1f2e3d4c5b6a79881f2e3d4c5b6a7988".to_owned(),
                },
            }
        );
        assert!(tracker.view().is_deciding());
        assert_eq!(tracker.awaiting(), Some(ID));
        // Il rapporto ripetuto non è un cambiamento.
        assert_eq!(tracker.poll(Poll::Report(&awaiting())), None);

        // Il commit non porta più il controller: il nome resta.
        let change = tracker
            .poll(Poll::Report(&report(
                PairingPhase::Committing,
                Some(ID),
                None,
                None,
            )))
            .expect("in scrittura");
        assert_eq!(
            change.next,
            PairingView::Committing {
                pairing_id: ID.to_owned(),
                name: Some("Pixel 8".to_owned()),
            }
        );
        assert!(tracker.view().is_deciding());
        assert_eq!(
            tracker.awaiting(),
            None,
            "in scrittura la decisione è già presa"
        );
        let change = tracker
            .poll(Poll::Report(&report(
                PairingPhase::Confirmed,
                Some(ID),
                None,
                None,
            )))
            .expect("confermata");
        assert_eq!(
            change.next,
            PairingView::Confirmed {
                pairing_id: ID.to_owned(),
                name: Some("Pixel 8".to_owned()),
            }
        );
        assert!(tracker.is_terminal());
        // Dopo la fine la finestra non dice più nulla.
        assert_eq!(tracker.poll(Poll::Report(&listening())), None);
        assert_eq!(tracker.poll(Poll::Gone), None);
    }

    #[test]
    fn the_view_is_serialized_in_camel_case() {
        let json = serde_json::to_value(PairingView::AwaitingConfirmation {
            pairing_id: ID.to_owned(),
            expires_at_ms: EXPIRES,
            pending: PendingView::from(&pending()),
        })
        .expect("serializzabile");
        assert_eq!(json["state"], "awaitingConfirmation");
        assert_eq!(json["pairingId"], ID);
        assert_eq!(json["expiresAtMs"], EXPIRES);
        assert_eq!(json["pending"]["name"], "Pixel 8");
        assert_eq!(json["pending"]["fingerprint"], "0123456789abcdef");
        assert_eq!(json["pending"]["code"], "48120937");
        assert_eq!(
            json["pending"]["controllerId"],
            "1f2e3d4c5b6a79881f2e3d4c5b6a7988"
        );

        let json = serde_json::to_value(PairingView::Ended {
            phase: EndPhase::Cancelled,
            reason: Some(PairingReason::LocalConfirmation),
            name: Some("Pixel 8".to_owned()),
            conflict: None,
        })
        .expect("serializzabile");
        assert_eq!(json["state"], "ended");
        assert_eq!(json["phase"], "cancelled");
        assert_eq!(json["reason"], "localConfirmation");
        assert_eq!(json["name"], "Pixel 8");

        // Senza nome la finestra dice `null`, non una stringa vuota.
        let json = serde_json::to_value(PairingView::Confirmed {
            pairing_id: ID.to_owned(),
            name: None,
        })
        .expect("serializzabile");
        assert_eq!(json["name"], serde_json::Value::Null);
        for (phase, name) in [
            (EndPhase::Expired, "expired"),
            (EndPhase::Cancelled, "cancelled"),
            (EndPhase::Failed, "failed"),
            (EndPhase::Interrupted, "interrupted"),
        ] {
            let json = serde_json::to_value(PairingView::Ended {
                phase,
                reason: None,
                name: None,
                conflict: None,
            })
            .expect("serializzabile");
            assert_eq!(json["phase"], name);
        }
    }

    #[test]
    fn a_closed_window_keeps_the_name_of_its_phone() {
        let mut tracker = Tracker::new(ID, EXPIRES);
        tracker.poll(Poll::Report(&awaiting())).expect("in attesa");
        let change = tracker
            .poll(Poll::Report(&report(
                PairingPhase::Cancelled,
                Some(ID),
                None,
                Some(PairingReason::Controller),
            )))
            .expect("annullata");
        assert_eq!(
            change.next,
            PairingView::Ended {
                phase: EndPhase::Cancelled,
                reason: Some(PairingReason::Controller),
                name: Some("Pixel 8".to_owned()),
                conflict: None,
            }
        );
        assert!(tracker.is_terminal());

        // Scaduta subito, senza che nessun telefono si sia proposto.
        let mut tracker = Tracker::new(ID, EXPIRES);
        let change = tracker
            .poll(Poll::Report(&report(
                PairingPhase::Expired,
                Some(ID),
                None,
                Some(PairingReason::Expired),
            )))
            .expect("scaduta");
        assert_eq!(
            change.next,
            PairingView::Ended {
                phase: EndPhase::Expired,
                reason: Some(PairingReason::Expired),
                name: None,
                conflict: None,
            }
        );

        // Un commit fallito porta il motivo del servizio.
        let mut tracker = Tracker::new(ID, EXPIRES);
        let change = tracker
            .poll(Poll::Report(&report(
                PairingPhase::Failed,
                Some(ID),
                None,
                Some(PairingReason::Internal),
            )))
            .expect("fallita");
        assert_eq!(
            change.next,
            PairingView::Ended {
                phase: EndPhase::Failed,
                reason: Some(PairingReason::Internal),
                name: None,
                conflict: None,
            }
        );
    }

    /// AD-070: una finestra che finisce per il conflitto con una voce attiva
    /// nomina quella voce — e soltanto con quel motivo.
    #[test]
    fn a_conflict_with_an_active_phone_names_it() {
        let conflict = PairingConflict {
            controller_id: "1f2e3d4c5b6a79881f2e3d4c5b6a7988".to_owned(),
            name: "Fabio's iPhone".to_owned(),
        };
        let mut tracker = Tracker::new(ID, EXPIRES);
        tracker.poll(Poll::Report(&awaiting())).expect("in attesa");
        let mut failed = report(
            PairingPhase::Failed,
            Some(ID),
            None,
            Some(PairingReason::AlreadyPaired),
        );
        failed.conflict = Some(conflict.clone());
        let change = tracker.poll(Poll::Report(&failed)).expect("conflitto");
        assert_eq!(
            change.next,
            PairingView::Ended {
                phase: EndPhase::Failed,
                reason: Some(PairingReason::AlreadyPaired),
                name: Some("Pixel 8".to_owned()),
                conflict: Some(ConflictView {
                    controller_id: "1f2e3d4c5b6a79881f2e3d4c5b6a7988".to_owned(),
                    name: "Fabio's iPhone".to_owned(),
                }),
            }
        );
        let json = serde_json::to_value(tracker.view()).expect("serializzabile");
        assert_eq!(json["reason"], "alreadyPaired");
        assert_eq!(json["conflict"]["name"], "Fabio's iPhone");
        assert_eq!(
            json["conflict"]["controllerId"],
            "1f2e3d4c5b6a79881f2e3d4c5b6a7988"
        );

        // Il conflitto senza il motivo che lo porta non si fa vedere.
        let mut stray = report(
            PairingPhase::Failed,
            Some(ID),
            None,
            Some(PairingReason::Internal),
        );
        stray.conflict = Some(conflict);
        let mut tracker = Tracker::new(ID, EXPIRES);
        let change = tracker.poll(Poll::Report(&stray)).expect("fallita");
        assert_eq!(
            change.next,
            PairingView::Ended {
                phase: EndPhase::Failed,
                reason: Some(PairingReason::Internal),
                name: None,
                conflict: None,
            }
        );
    }

    #[test]
    fn another_window_or_no_window_means_the_conclusion_was_not_seen() {
        const OTHER: &str = "00000000000000000000000000000000";
        for other in [
            report(PairingPhase::Listening, Some(OTHER), None, None),
            report(PairingPhase::Inactive, None, None, None),
            report(PairingPhase::Confirmed, Some(OTHER), None, None),
        ] {
            let mut tracker = Tracker::new(ID, EXPIRES);
            let change = tracker
                .poll(Poll::Report(&other))
                .expect("la finestra è sparita");
            assert_eq!(
                change.next,
                PairingView::Ended {
                    phase: EndPhase::Interrupted,
                    reason: None,
                    name: None,
                    conflict: None,
                },
                "{other:?}"
            );
            assert!(tracker.is_terminal());
        }
    }

    #[test]
    fn a_window_that_stops_answering_is_lost_after_the_failures() {
        assert_eq!(MAX_FAILURES, 6);
        let mut tracker = Tracker::new(ID, EXPIRES);
        for _ in 1..MAX_FAILURES {
            assert_eq!(tracker.poll(Poll::Failed), None);
        }
        // Una risposta in mezzo azzera il conteggio.
        assert_eq!(tracker.poll(Poll::Report(&listening())), None);
        for _ in 1..MAX_FAILURES {
            assert_eq!(tracker.poll(Poll::Failed), None);
        }
        let change = tracker.poll(Poll::Failed).expect("persa");
        assert_eq!(
            change.next,
            PairingView::Ended {
                phase: EndPhase::Interrupted,
                reason: None,
                name: None,
                conflict: None,
            }
        );

        // Il daemon sparito non aspetta il conteggio.
        let mut tracker = Tracker::new(ID, EXPIRES);
        assert!(tracker.poll(Poll::Gone).is_some());
        assert!(tracker.is_terminal());
    }

    #[test]
    fn closing_during_the_confirmation_declines() {
        let mut tracker = Tracker::new(ID, EXPIRES);
        assert_eq!(tracker.awaiting(), None);
        // In ascolto nessuna decisione è dovuta: la finestra resta com'è.
        assert_eq!(tracker.declined(), None);
        assert_eq!(tracker.view(), &listening_view());

        let mut tracker = Tracker::new(ID, EXPIRES);
        tracker.poll(Poll::Report(&awaiting())).expect("in attesa");
        assert_eq!(tracker.awaiting(), Some(ID));
        assert_eq!(
            tracker.declined(),
            Some(ID.to_owned()),
            "il rifiuto da consegnare"
        );
        assert_eq!(
            tracker.view(),
            &PairingView::Ended {
                phase: EndPhase::Cancelled,
                reason: Some(PairingReason::LocalConfirmation),
                name: Some("Pixel 8".to_owned()),
                conflict: None,
            }
        );
        assert!(tracker.is_terminal());
        assert_eq!(tracker.awaiting(), None);
        assert_eq!(tracker.declined(), None);
    }

    #[test]
    fn a_missing_pending_in_the_confirmation_is_not_a_change() {
        let mut tracker = Tracker::new(ID, EXPIRES);
        assert_eq!(
            tracker.poll(Poll::Report(&report(
                PairingPhase::AwaitingConfirmation,
                Some(ID),
                None,
                None
            ))),
            None
        );
        assert!(!tracker.view().is_terminal());
        // Un rapporto senza scadenza non inventa una scadenza diversa.
        let mut without = listening();
        without.expires_at_ms = None;
        assert_eq!(tracker.poll(Poll::Report(&without)), None);
    }

    #[test]
    fn codes_and_fingerprints_are_grouped_by_four() {
        assert_eq!(grouped("48120937"), "4812 0937");
        assert_eq!(grouped("0123456789abcdef"), "0123 4567 89ab cdef");
        assert_eq!(grouped("482913"), "4829 13");
        assert_eq!(grouped(""), "");
    }
}
