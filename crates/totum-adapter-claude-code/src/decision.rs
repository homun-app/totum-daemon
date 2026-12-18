//! Le cornici che chiudono una richiesta di approvazione (M5): la decisione
//! dell'adapter all'hook, la conferma dell'hook all'adapter e la riga che
//! l'hook scrive su stdout per Claude Code.
//!
//! Ognuna ha una sola forma e ne ammette soltanto quella: una cornice diversa
//! non è una decisione. Per l'hook è la regola che conta di più, perché è
//! l'ultimo anello prima di Claude Code: in ogni caso diverso da una decisione
//! ricevuta e valida non scrive nulla, e la richiesta resta al terminale.
//! `interrupt` è sempre falso: un rifiuto ferma lo strumento, non il turno.

use serde::Serialize;
use serde_json::Value;
use totum_contract::limits::MAX_SHORT_TEXT_CHARS;

use crate::ids;

/// Testo del rifiuto quando l'hub non ne dà uno.
pub(crate) const DEFAULT_DENY_MESSAGE: &str = "Denied by Totum";

/// Massima dimensione di una cornice di decisione o di conferma.
///
/// Un `reason` valido ha al più 256 caratteri; con caratteri da 4 byte sono
/// 1024 byte UTF-8, che `serde_json` lascia inalterati, più l'involucro della
/// cornice. Il limite deve contenerli tutti — una decisione valida non si
/// perde mai per la sua lunghezza — e resta stretto, perché l'hook legge la
/// cornice senza scadenza propria e verifica la lunghezza dichiarata prima di
/// allocare il corpo.
pub(crate) const MAX_FRAME_BYTES: usize = 2048;

// Il limite contiene sempre il motivo valido più lungo: 256 caratteri da
// 4 byte, più l'involucro della cornice.
const _: () = assert!(MAX_FRAME_BYTES >= 4 * MAX_SHORT_TEXT_CHARS + 64);

/// Versione corrente delle cornici.
const FRAME_VERSION: u32 = 1;

/// Nome dell'evento nella riga per Claude Code.
const HOOK_EVENT: &str = "PermissionRequest";

/// Decisione dell'hub per una richiesta.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// L'azione è approvata.
    Allow,
    /// L'azione è rifiutata; `message` è il `reason` del rifiuto, se l'hub ne
    /// ha dato uno.
    Deny { message: Option<String> },
}

impl Decision {
    /// La riga per Claude Code, terminata da `\n`: l'oggetto della decisione
    /// e nessun altro campo.
    pub(crate) fn output_line(&self) -> Option<String> {
        let decision = match self {
            Self::Allow => DecisionOutput {
                behavior: "allow",
                message: None,
                interrupt: None,
            },
            Self::Deny { message } => DecisionOutput {
                behavior: "deny",
                message: Some(
                    message
                        .clone()
                        .unwrap_or_else(|| DEFAULT_DENY_MESSAGE.to_owned()),
                ),
                interrupt: Some(false),
            },
        };
        let output = HookOutput {
            hook_specific_output: HookSpecificOutput {
                hook_event_name: HOOK_EVENT,
                decision,
            },
        };
        let mut line = serde_json::to_string(&output).ok()?;
        line.push('\n');
        Some(line)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HookOutput {
    hook_specific_output: HookSpecificOutput,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HookSpecificOutput {
    hook_event_name: &'static str,
    decision: DecisionOutput,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DecisionOutput {
    behavior: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    interrupt: Option<bool>,
}

/// Cornice di decisione (adapter → hook), al più una per connessione:
/// `{"v":1,"decision":"allow"}` oppure `{"v":1,"decision":"deny","message":…}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct DecisionFrame {
    v: u32,
    decision: DecisionKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum DecisionKind {
    Allow,
    Deny,
}

impl DecisionFrame {
    pub(crate) fn new(decision: &Decision) -> Self {
        let (decision, message) = match decision {
            Decision::Allow => (DecisionKind::Allow, None),
            Decision::Deny { message } => (DecisionKind::Deny, message.clone()),
        };
        Self {
            v: FRAME_VERSION,
            decision,
            message,
        }
    }

    /// La cornice in JSON compatto; `None` se supera il limite.
    pub(crate) fn encode(&self) -> Option<Vec<u8>> {
        let body = serde_json::to_vec(self).ok()?;
        (body.len() <= MAX_FRAME_BYTES).then_some(body)
    }
}

/// Decodifica una cornice di decisione letta dall'hook; `None` se non è
/// esattamente una delle due forme ammesse.
pub(crate) fn decode_decision(body: &[u8]) -> Option<Decision> {
    if body.len() > MAX_FRAME_BYTES {
        return None;
    }
    let Value::Object(fields) = serde_json::from_slice::<Value>(body).ok()? else {
        return None;
    };
    // `1` e soltanto `1`: una stringa o un numero con la virgola non sono la
    // versione della cornice.
    if fields.get("v")?.as_u64() != Some(u64::from(FRAME_VERSION)) {
        return None;
    }
    match fields.get("decision")?.as_str()? {
        "allow" if fields.len() == 2 => Some(Decision::Allow),
        "deny" => {
            let message = match fields.get("message") {
                None if fields.len() == 2 => None,
                Some(Value::String(message))
                    if fields.len() == 3 && ids::is_short_text(message) =>
                {
                    Some(message.clone())
                }
                _ => return None,
            };
            Some(Decision::Deny { message })
        }
        _ => None,
    }
}

/// La cornice di conferma (hook → adapter), dopo la scrittura su stdout:
/// `{"v":1,"delivered":true}`.
pub(crate) fn encode_confirmation() -> &'static [u8] {
    br#"{"v":1,"delivered":true}"#
}

/// Vero se `body` è la conferma: `v` pari a 1, `delivered` vero e nessun
/// altro campo.
pub(crate) fn is_confirmation(body: &[u8]) -> bool {
    if body.len() > MAX_FRAME_BYTES {
        return false;
    }
    let Ok(Value::Object(fields)) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    fields.len() == 2
        && fields
            .get("v")
            .is_some_and(|v| v.as_u64() == Some(u64::from(FRAME_VERSION)))
        && fields.get("delivered") == Some(&Value::Bool(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decision_json(decision: &Decision) -> Value {
        let line = decision.output_line().expect("riga");
        assert!(line.ends_with('\n') && !line[..line.len() - 1].contains('\n'));
        serde_json::from_str(&line).expect("json")
    }

    #[test]
    fn the_output_line_is_exactly_the_object_of_the_specification() {
        assert_eq!(
            decision_json(&Decision::Allow),
            serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "PermissionRequest",
                    "decision": { "behavior": "allow" }
                }
            })
        );
        assert_eq!(
            decision_json(&Decision::Deny {
                message: Some("Not now".to_owned())
            }),
            serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "PermissionRequest",
                    "decision": { "behavior": "deny", "message": "Not now", "interrupt": false }
                }
            })
        );
        // Senza un motivo vale il testo fisso.
        assert_eq!(
            decision_json(&Decision::Deny { message: None }),
            serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "PermissionRequest",
                    "decision": { "behavior": "deny", "message": "Denied by Totum", "interrupt": false }
                }
            })
        );
        // Forma esatta: un solo oggetto per riga, chiavi nell'ordine della specifica.
        assert_eq!(
            Decision::Allow.output_line().as_deref(),
            Some(
                "{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"allow\"}}}\n"
            )
        );
        assert_eq!(
            Decision::Deny {
                message: Some("Not now".to_owned())
            }
            .output_line()
            .as_deref(),
            Some(
                "{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"deny\",\"message\":\"Not now\",\"interrupt\":false}}}\n"
            )
        );
    }

    #[test]
    fn frames_round_trip_through_the_two_allowed_shapes() {
        let allow = DecisionFrame::new(&Decision::Allow);
        assert_eq!(
            allow.encode().as_deref(),
            Some(br#"{"v":1,"decision":"allow"}"#.as_slice())
        );
        assert_eq!(
            decode_decision(&allow.encode().expect("cornice")),
            Some(Decision::Allow)
        );

        let denied = DecisionFrame::new(&Decision::Deny {
            message: Some("Not now".to_owned()),
        });
        assert_eq!(
            denied.encode().as_deref(),
            Some(br#"{"v":1,"decision":"deny","message":"Not now"}"#.as_slice())
        );
        assert_eq!(
            decode_decision(&denied.encode().expect("cornice")),
            Some(Decision::Deny {
                message: Some("Not now".to_owned())
            })
        );

        let without_reason = DecisionFrame::new(&Decision::Deny { message: None });
        assert_eq!(
            without_reason.encode().as_deref(),
            Some(br#"{"v":1,"decision":"deny"}"#.as_slice())
        );
        assert_eq!(
            decode_decision(&without_reason.encode().expect("cornice")),
            Some(Decision::Deny { message: None })
        );
    }

    #[test]
    fn anything_else_is_not_a_decision() {
        let cases: Vec<Vec<u8>> = vec![
            // I casi della prova di accettazione `m5_a16`.
            b"not json".to_vec(),
            br#"{"v":1,"decision":"maybe"}"#.to_vec(),
            br#"{"v":2,"decision":"allow"}"#.to_vec(),
            br#"{"v":1,"decision":"allow","extra":true}"#.to_vec(),
            br#"{"v":1}"#.to_vec(),
            // Versione e decisione di tipo errato.
            br#"{"v":"1","decision":"allow"}"#.to_vec(),
            br#"{"v":1.0,"decision":"allow"}"#.to_vec(),
            br#"{"v":0,"decision":"allow"}"#.to_vec(),
            br#"{"decision":"allow"}"#.to_vec(),
            br#"{"v":1,"decision":"Allow"}"#.to_vec(),
            br#"{"v":1,"decision":"deny"}extra"#.to_vec(),
            // Campi non ammessi.
            br#"{"v":1,"decision":"deny","message":"x","extra":1}"#.to_vec(),
            br#"{"v":1,"decision":"allow","message":"x"}"#.to_vec(),
            br#"{"v":1,"decision":"deny","interrupt":true}"#.to_vec(),
            // `message` che non è un testo breve del contratto.
            br#"{"v":1,"decision":"deny","message":null}"#.to_vec(),
            br#"{"v":1,"decision":"deny","message":7}"#.to_vec(),
            br#"{"v":1,"decision":"deny","message":""}"#.to_vec(),
            br#"{"v":1,"decision":"deny","message":"a\nb"}"#.to_vec(),
            format!(
                "{{\"v\":1,\"decision\":\"deny\",\"message\":\"{}\"}}",
                "x".repeat(MAX_SHORT_TEXT_CHARS + 1)
            )
            .into_bytes(),
            // Non un oggetto.
            b"[]".to_vec(),
            b"null".to_vec(),
            b"".to_vec(),
            vec![b' '; MAX_FRAME_BYTES + 1],
        ];
        for case in &cases {
            assert_eq!(decode_decision(case), None, "{case:?}");
        }
        // Un motivo di 256 caratteri è ammesso.
        let reason = "x".repeat(MAX_SHORT_TEXT_CHARS);
        let full = format!("{{\"v\":1,\"decision\":\"deny\",\"message\":\"{reason}\"}}",);
        assert_eq!(
            decode_decision(full.as_bytes()),
            Some(Decision::Deny {
                message: Some(reason)
            })
        );
    }

    #[test]
    fn a_valid_reason_always_fits_the_frame() {
        // Un motivo valido ha al più 256 caratteri. Con caratteri da 4 byte,
        // che `serde_json` lascia inalterati, sono 1024 byte: la cornice li
        // contiene e fa il giro completo.
        let reason = "\u{1D11E}".repeat(MAX_SHORT_TEXT_CHARS);
        assert_eq!(reason.chars().count(), MAX_SHORT_TEXT_CHARS);
        assert_eq!(reason.len(), 4 * MAX_SHORT_TEXT_CHARS);
        assert!(ids::is_short_text(&reason));
        let frame = DecisionFrame::new(&Decision::Deny {
            message: Some(reason.clone()),
        });
        let body = frame.encode().expect("la cornice entra nel limite");
        assert!(body.len() <= MAX_FRAME_BYTES, "{}", body.len());
        assert_eq!(
            decode_decision(&body),
            Some(Decision::Deny {
                message: Some(reason)
            })
        );
        // Il caso che cresce di più con l'escape di `serde_json`: ogni
        // carattere raddoppia (`"` diventa `\"`), ma sono al massimo 512
        // byte, meno dei 1024 di sopra.
        let quoted = "\"".repeat(MAX_SHORT_TEXT_CHARS);
        let body = DecisionFrame::new(&Decision::Deny {
            message: Some(quoted.clone()),
        })
        .encode()
        .expect("la cornice entra nel limite");
        assert!(body.len() <= MAX_FRAME_BYTES);
        assert_eq!(
            decode_decision(&body),
            Some(Decision::Deny {
                message: Some(quoted)
            })
        );
        // Oltre i 256 caratteri non è più un motivo valido, per quanto la
        // cornice resti entro il limite.
        let over = format!(
            "{{\"v\":1,\"decision\":\"deny\",\"message\":\"{}\"}}",
            "\u{1D11E}".repeat(MAX_SHORT_TEXT_CHARS + 1)
        );
        assert!(over.len() <= MAX_FRAME_BYTES);
        assert_eq!(decode_decision(over.as_bytes()), None);
    }

    #[test]
    fn a_reason_follows_the_contract_rule_only() {
        // Il `message` è il `reason` di un rifiuto: lo scrive chi approva e
        // il contratto lo ha già validato. La regola sui caratteri
        // ingannevoli protegge chi approva da un testo del runtime (la
        // descrizione dell'azione), non l'runtime da un testo dell'approvatore:
        // un motivo con un segno tipografico legittimo non deve perdere il
        // rifiuto. Si applica la sola regola del contratto (`ids::is_short_text`).
        for reason in [
            "Nope 🙅\u{200D}♂️",
            " texte \u{200E}copié",
            "non\u{2028}ora",
        ] {
            assert!(!ids::is_shown_text(reason), "{reason:?}");
            let body = DecisionFrame::new(&Decision::Deny {
                message: Some(reason.to_owned()),
            })
            .encode()
            .expect("cornice");
            assert_eq!(
                decode_decision(&body),
                Some(Decision::Deny {
                    message: Some(reason.to_owned())
                }),
                "{reason:?}"
            );
        }
    }

    #[test]
    fn the_confirmation_has_one_shape_only() {
        assert!(is_confirmation(encode_confirmation()));
        assert_eq!(encode_confirmation(), br#"{"v":1,"delivered":true}"#);
        // Stesso contenuto in un'altra forma di JSON.
        assert!(is_confirmation(br#" {"delivered":true,"v":1} "#));
        for other in [
            &br#"{"v":1,"delivered":false}"#[..],
            &br#"{"v":1}"#[..],
            &br#"{"v":2,"delivered":true}"#[..],
            &br#"{"v":1,"delivered":"true"}"#[..],
            &br#"{"v":1,"delivered":true,"extra":0}"#[..],
            &br#"{"v":1,"decision":"allow"}"#[..],
            &b"not json"[..],
            &b""[..],
        ] {
            assert!(!is_confirmation(other), "{other:?}");
        }
        assert!(!is_confirmation(&vec![b' '; MAX_FRAME_BYTES + 1]));
    }
}
