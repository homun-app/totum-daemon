//! I permessi di un telefono come li sceglie l'utente (AD-071).
//!
//! Nel foglio di pairing, al passo del codice di verifica, e in «Edit
//! permissions» di Connections c'è una sola scelta, col valore predefinito
//! acceso: **«See and answer my agents»** — destinazione `hub`, tipi `approval`
//! e `input`, classe massima `high` — e un interruttore, **«Also let this phone
//! start new sessions»** — l'azione `startSession` — acceso per default. Il
//! clic che conferma è la conferma esplicita dell'ampliamento (ADR-035): i
//! grant entrano nella voce nello stesso commit che la crea, e si cambiano a
//! caldo da Connections senza fermare il daemon.
//!
//! [`PermissionChoice`] è il valore dei due interruttori; [`PermissionChoice::grants`]
//! è il `GrantSet` del contratto che la scelta produce, l'unico modo con cui
//! l'applicazione compone i grant di un telefono. La classe massima è sempre
//! `high`: è ciò che serve a decidere le richieste degli agenti, e una classe
//! più bassa si concede dalla riga di comando.
//!
//! L'interruttore delle sessioni dipende dal primo: `startSession` senza una
//! destinazione non copre nessun progetto (N3), così con «See and answer» spento
//! anche l'avvio delle sessioni è spento — [`PermissionChoice::with_see_and_answer`]
//! lo applica, e nessun foglio lascia accesa un'azione che non ha dove agire.

use serde::{Deserialize, Serialize};
use totum_contract::GrantSet;
use totum_contract::surface_b::{ControllerAction, RequestKind};

/// I due interruttori dei permessi di un telefono.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PermissionChoice {
    /// «See and answer my agents»: il telefono vede le sessioni dell'hub e
    /// decide approvazioni e domande, fino alla classe `high`.
    pub see_and_answer: bool,
    /// «Also let this phone start new sessions»: l'azione `startSession`.
    pub start_sessions: bool,
}

impl PermissionChoice {
    /// Il valore predefinito del foglio di pairing: acceso e acceso.
    pub const DEFAULT: Self = Self {
        see_and_answer: true,
        start_sessions: true,
    };

    /// Nessun permesso: spento e spento. È ciò che resta quando si toglie
    /// «See and answer» — l'avvio delle sessioni non ha dove agire.
    pub const NONE: Self = Self {
        see_and_answer: false,
        start_sessions: false,
    };

    /// Cambia il primo interruttore: spento, spegne anche il secondo.
    pub const fn with_see_and_answer(self, see_and_answer: bool) -> Self {
        if see_and_answer {
            Self {
                see_and_answer: true,
                start_sessions: self.start_sessions,
            }
        } else {
            Self::NONE
        }
    }

    /// I grant del contratto che questa scelta produce: l'intero insieme con
    /// cui la voce nasce o viene riscritta.
    pub fn grants(&self) -> GrantSet {
        let mut grants = GrantSet::none();
        if self.see_and_answer {
            grants.destinations.push("hub".to_owned());
            grants.kinds.push(RequestKind::Approval);
            grants.kinds.push(RequestKind::Input);
        }
        if self.start_sessions {
            grants.actions.push(ControllerAction::StartSession);
        }
        grants
    }
}

#[cfg(test)]
mod tests {
    use totum_contract::surface_b::{ControllerAction, RequestKind, RiskClass};

    use super::PermissionChoice;

    #[test]
    fn the_default_choice_sees_and_answers_the_hub_and_starts_sessions() {
        let grants = PermissionChoice::DEFAULT.grants();
        assert_eq!(grants.max_class, RiskClass::High);
        assert_eq!(grants.destinations, ["hub"]);
        assert_eq!(grants.kinds, [RequestKind::Approval, RequestKind::Input]);
        assert_eq!(grants.actions, [ControllerAction::StartSession]);
    }

    #[test]
    fn without_see_and_answer_nothing_is_granted() {
        let grants = PermissionChoice::NONE.grants();
        assert_eq!(
            grants.max_class,
            RiskClass::High,
            "la classe resta prudente"
        );
        assert!(grants.destinations.is_empty());
        assert!(grants.kinds.is_empty());
        assert!(grants.actions.is_empty());
    }

    #[test]
    fn the_switches_map_to_the_grants_and_back() {
        let only_sessions = PermissionChoice {
            see_and_answer: true,
            start_sessions: false,
        };
        let grants = only_sessions.grants();
        assert_eq!(grants.destinations, ["hub"]);
        assert_eq!(grants.kinds.len(), 2);
        assert!(grants.actions.is_empty());
        // «See and answer» spento spegne anche l'avvio delle sessioni.
        let off = PermissionChoice::DEFAULT.with_see_and_answer(false);
        assert_eq!(off, PermissionChoice::NONE);
        assert!(off.grants().actions.is_empty());
        // Riacceso, l'interruttore delle sessioni resta spento finché non si
        // riaccende: la scelta è dell'utente.
        let back = off.with_see_and_answer(true);
        assert!(back.see_and_answer);
        assert!(!back.start_sessions);
        assert_eq!(back.grants().actions.len(), 0);
    }

    #[test]
    fn the_choice_crosses_the_boundary_in_camel_case() {
        let json = serde_json::to_value(PermissionChoice {
            see_and_answer: true,
            start_sessions: false,
        })
        .expect("serializzabile");
        assert_eq!(
            json,
            serde_json::json!({ "seeAndAnswer": true, "startSessions": false })
        );
        let back: PermissionChoice = serde_json::from_value(json).expect("decodificabile");
        assert!(!back.start_sessions);
        assert!(
            serde_json::from_value::<PermissionChoice>(serde_json::json!({ "seeAndAnswer": true }))
                .is_err()
        );
    }
}
