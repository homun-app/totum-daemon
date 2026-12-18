//! Normalizzazione degli stati Totum.
//!
//! Due fonti, con una precedenza: i segnali degli hook sono più recenti e
//! precisi; lo `status` della discovery vale solo per un'esecuzione che non ha
//! ancora ricevuto segnali. Qui ci sono soltanto funzioni pure, senza I/O.
//!
//! M5 aggiunge una regola sulle richieste di approvazione: il primo segnale
//! successivo della stessa esecuzione che dimostra che il dialogo non è più
//! aperto le chiude, senza attendere la fine dell'hook. M6.1 aggiunge le
//! regole delle richieste di input: quali segnali le aprono
//! ([`opens_input`]), quali provano che il testo consegnato dal canale è
//! stato consumato ([`confirms_input`]) e quali le chiudono sul terminale
//! ([`closes_input_requests`]).

use totum_contract::surface_c::{CompletionReason, SessionState};

/// Effetto di un segnale di hook su un'esecuzione.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SignalEffect {
    /// Stato osservato dal runtime.
    State(SessionState),
    /// Conclusione dell'esecuzione (`SessionEnd`).
    Ended(CompletionReason),
    /// Nessun cambio di stato.
    None,
}

/// Normalizza un evento degli hook.
///
/// `notification_type` e `reason` sono i campi omonimi del payload, presenti
/// solo quando il payload li porta.
pub(crate) fn hook_effect(
    event: &str,
    notification_type: Option<&str>,
    reason: Option<&str>,
) -> SignalEffect {
    match event {
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "PostToolUseFailure" => {
            SignalEffect::State(SessionState::Working)
        }
        "PermissionRequest" => SignalEffect::State(SessionState::Approval),
        "Notification" => match notification_type {
            Some("permission_prompt") => SignalEffect::State(SessionState::Approval),
            Some("idle_prompt") | Some("elicitation_dialog") => {
                SignalEffect::State(SessionState::Input)
            }
            _ => SignalEffect::None,
        },
        "Stop" => SignalEffect::State(SessionState::Completed),
        // [da validare] dalla prova dal vivo.
        "StopFailure" => SignalEffect::State(SessionState::Error),
        "SessionEnd" => SignalEffect::Ended(match reason {
            Some("clear") | Some("logout") | Some("prompt_input_exit") => {
                CompletionReason::Completed
            }
            _ => CompletionReason::Unknown,
        }),
        // `SessionStart`, eventi sconosciuti: nessun cambio.
        _ => SignalEffect::None,
    }
}

/// Eventi il cui arrivo, per la stessa esecuzione, dimostra che il dialogo di
/// approvazione non è più aperto.
const CLOSES_REQUESTS: [&str; 6] = [
    "UserPromptSubmit",
    "PostToolUse",
    "PostToolUseFailure",
    "Stop",
    "StopFailure",
    "SessionEnd",
];

/// Vero se un segnale con questo evento chiude localmente le richieste di
/// approvazione ancora aperte della sua esecuzione (M5).
///
/// `PreToolUse` e `Notification` non chiudono: con strumenti in parallelo
/// possono arrivare mentre il dialogo è ancora aperto. Né li chiude un nuovo
/// `PermissionRequest`: più richieste nella stessa sessione sono indipendenti.
pub(crate) fn closes_requests(event: &str) -> bool {
    CLOSES_REQUESTS.contains(&event)
}

/// Eventi che, elaborati dopo l'invio di una cornice `deliver`, provano che
/// l'esecuzione ha consumato l'evento del canale (M6.1, «Effetto
/// osservabile»). `Notification` e `PermissionRequest` non provano nulla.
const INPUT_EFFECTS: [&str; 6] = [
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "Stop",
    "StopFailure",
];

/// Eventi che chiudono localmente una richiesta di input ancora aperta della
/// stessa esecuzione (M6.1, «Chiusura locale»): qui c'è anche `PreToolUse`,
/// che per le approvazioni non chiude, e `PermissionRequest`, che è già una
/// risposta dell'utente al terminale.
const CLOSES_INPUT: [&str; 8] = [
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionRequest",
    "Stop",
    "StopFailure",
    "SessionEnd",
];

/// Vero se questo `Notification` chiede una risposta di testo e apre una
/// richiesta di input (M6.1): soltanto `idle_prompt`; `elicitation_dialog` è
/// un cambio di stato e nulla più.
pub(crate) fn opens_input(event: &str, notification_type: Option<&str>) -> bool {
    event == "Notification" && notification_type == Some("idle_prompt")
}

/// Vero se il segnale apre una richiesta di input di una sessione background
/// di Totum (M6.2): la fine di un turno è l'attesa di un nuovo testo, che in
/// background arriva solo tramite resume. `idle_prompt` non arriva in
/// background ([da validare] dalla prova dal vivo).
pub(crate) fn opens_background_input(event: &str) -> bool {
    matches!(event, "Stop" | "StopFailure")
}

/// Vero se il segnale prova che l'esecuzione ha consumato il testo consegnato
/// (M6.1).
pub(crate) fn confirms_input(event: &str) -> bool {
    INPUT_EFFECTS.contains(&event)
}

/// Vero se il segnale chiude localmente una richiesta di input aperta della
/// sua esecuzione (M6.1). `Notification` non chiude.
pub(crate) fn closes_input_requests(event: &str) -> bool {
    CLOSES_INPUT.contains(&event)
}

/// Vero se il segnale prova che un'azione approvata è stata eseguita (C2):
/// soltanto gli eventi post-strumento, che portano l'impronta dell'azione.
/// `PreToolUse` dimostra che lo strumento sta per partire, non che sia stato
/// applicato, e non porta l'impronta; gli altri segnali non provano nulla.
pub(crate) fn proves_execution(event: &str) -> bool {
    matches!(event, "PostToolUse" | "PostToolUseFailure")
}

/// Normalizza lo `status` di una voce di `claude agents --json`.
pub(crate) fn discovery_state(status: Option<&str>, waiting_for: Option<&str>) -> SessionState {
    match status {
        Some("busy") => SessionState::Working,
        Some("waiting") if waiting_for.is_some_and(|value| value.contains("permission")) => {
            SessionState::Approval
        }
        Some("waiting") | Some("idle") => SessionState::Input,
        _ => SessionState::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_events_map_to_totum_states() {
        let cases = [
            ("UserPromptSubmit", SessionState::Working),
            ("PreToolUse", SessionState::Working),
            ("PostToolUse", SessionState::Working),
            ("PostToolUseFailure", SessionState::Working),
            ("PermissionRequest", SessionState::Approval),
            ("Stop", SessionState::Completed),
            ("StopFailure", SessionState::Error),
        ];
        for (event, expected) in cases {
            assert_eq!(
                hook_effect(event, None, None),
                SignalEffect::State(expected),
                "{event}"
            );
        }
    }

    #[test]
    fn notifications_depend_on_their_type() {
        assert_eq!(
            hook_effect("Notification", Some("permission_prompt"), None),
            SignalEffect::State(SessionState::Approval)
        );
        for kind in ["idle_prompt", "elicitation_dialog"] {
            assert_eq!(
                hook_effect("Notification", Some(kind), None),
                SignalEffect::State(SessionState::Input),
                "{kind}"
            );
        }
        assert_eq!(
            hook_effect("Notification", Some("auth_success"), None),
            SignalEffect::None
        );
        assert_eq!(hook_effect("Notification", None, None), SignalEffect::None);
    }

    #[test]
    fn session_end_carries_the_completion() {
        for reason in ["clear", "logout", "prompt_input_exit"] {
            assert_eq!(
                hook_effect("SessionEnd", None, Some(reason)),
                SignalEffect::Ended(CompletionReason::Completed),
                "{reason}"
            );
        }
        assert_eq!(
            hook_effect("SessionEnd", None, Some("other")),
            SignalEffect::Ended(CompletionReason::Unknown)
        );
        assert_eq!(
            hook_effect("SessionEnd", None, None),
            SignalEffect::Ended(CompletionReason::Unknown)
        );
    }

    #[test]
    fn start_and_unknown_events_do_not_change_the_state() {
        assert_eq!(
            hook_effect("SessionStart", None, Some("startup")),
            SignalEffect::None
        );
        assert_eq!(hook_effect("PreCompact", None, None), SignalEffect::None);
        assert_eq!(hook_effect("", None, None), SignalEffect::None);
    }

    #[test]
    fn only_later_signals_of_the_execution_close_the_requests() {
        for event in [
            "UserPromptSubmit",
            "PostToolUse",
            "PostToolUseFailure",
            "Stop",
            "StopFailure",
            "SessionEnd",
        ] {
            assert!(closes_requests(event), "{event}");
        }
        for event in [
            "PreToolUse",
            "Notification",
            "PermissionRequest",
            "SessionStart",
            "PreCompact",
            "",
        ] {
            assert!(!closes_requests(event), "{event}");
        }
        // I nomi degli eventi sono esatti.
        assert!(!closes_requests("posttooluse"));
        assert!(!closes_requests("Stop "));
    }

    #[test]
    fn only_idle_prompt_opens_an_input_request() {
        assert!(opens_input("Notification", Some("idle_prompt")));
        // L'elicitazione attende dati strutturati, non una risposta di testo.
        for kind in [Some("elicitation_dialog"), Some("permission_prompt"), None] {
            assert!(!opens_input("Notification", kind), "{kind:?}");
        }
        for event in ["UserPromptSubmit", "PermissionRequest", "SessionStart", ""] {
            assert!(!opens_input(event, Some("idle_prompt")), "{event}");
        }
        assert!(!opens_input("notification", Some("idle_prompt")));
        assert!(!opens_input("Notification", Some("Idle_Prompt")));
    }

    #[test]
    fn the_end_of_a_turn_opens_the_input_of_a_background_session() {
        assert!(opens_background_input("Stop"));
        assert!(opens_background_input("StopFailure"));
        for event in [
            "UserPromptSubmit",
            "PreToolUse",
            "PostToolUse",
            "PermissionRequest",
            "Notification",
            "SessionEnd",
            "stop",
            "",
        ] {
            assert!(!opens_background_input(event), "{event}");
        }
    }

    #[test]
    fn the_input_effects_are_the_observable_ones() {
        for event in [
            "UserPromptSubmit",
            "PreToolUse",
            "PostToolUse",
            "PostToolUseFailure",
            "Stop",
            "StopFailure",
        ] {
            assert!(confirms_input(event), "{event}");
        }
        // Non provano nulla: un dialogo di permesso o una notifica possono
        // arrivare senza che il testo sia stato consumato, e `SessionEnd`
        // non ha consumato nulla.
        for event in [
            "Notification",
            "PermissionRequest",
            "SessionStart",
            "SessionEnd",
            "PreCompact",
            "",
        ] {
            assert!(!confirms_input(event), "{event}");
        }
    }

    #[test]
    fn the_signals_that_close_an_input_request_include_pre_tool_use() {
        for event in [
            "UserPromptSubmit",
            "PreToolUse",
            "PostToolUse",
            "PostToolUseFailure",
            "PermissionRequest",
            "Stop",
            "StopFailure",
            "SessionEnd",
        ] {
            assert!(closes_input_requests(event), "{event}");
        }
        for event in ["Notification", "SessionStart", "PreCompact", ""] {
            assert!(!closes_input_requests(event), "{event}");
        }
        assert!(!closes_input_requests("pretooluse"));
    }

    #[test]
    fn discovery_status_maps_to_totum_states() {
        assert_eq!(discovery_state(Some("busy"), None), SessionState::Working);
        assert_eq!(
            discovery_state(Some("waiting"), Some("permission prompt")),
            SessionState::Approval
        );
        assert_eq!(
            discovery_state(Some("waiting"), Some("something else")),
            SessionState::Input
        );
        assert_eq!(discovery_state(Some("waiting"), None), SessionState::Input);
        assert_eq!(discovery_state(Some("idle"), None), SessionState::Input);
        assert_eq!(discovery_state(None, None), SessionState::Unknown);
        assert_eq!(
            discovery_state(Some("hibernating"), None),
            SessionState::Unknown
        );
        assert_eq!(discovery_state(Some("Busy"), None), SessionState::Unknown);
    }
}
