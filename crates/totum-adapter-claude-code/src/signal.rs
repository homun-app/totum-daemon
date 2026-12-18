//! Cornici inoltrate dall'hook all'adapter sul socket degli hook.
//!
//! Quattro byte big-endian di lunghezza (la cornice del contratto), poi un
//! oggetto JSON. Due forme:
//!
//! - la **cornice del segnale** (M4): `v`, `event`, `sessionId`, `pid` e `cwd`
//!   sono obbligatori, `notificationType` e `reason` facoltativi e presenti
//!   solo se il payload li porta; da C2 un `digest` facoltativo è ammesso
//!   soltanto con `PostToolUse` e `PostToolUseFailure` e porta l'impronta
//!   dell'azione eseguita, mai `tool_input`;
//! - la **cornice della richiesta** (M5): gli stessi campi obbligatori più
//!   `action`, obbligatoria con `PermissionRequest` e con nessun altro evento.
//!   Porta soltanto la descrizione e l'impronta dell'azione, mai `tool_input`.
//!
//! L'hook scrive soltanto questi campi (minimizzazione, TB-15); l'adapter
//! scarta una cornice con un `v` diverso da 1, un campo non ammesso, un tipo
//! errato o un corpo oltre [`MAX_FRAME_BYTES`]. [`HookFrame::decode`] è
//! l'unico punto di decodifica: distingue le due forme e decide che fare
//! della connessione.

use std::os::unix::net::UnixStream;

use serde::{Deserialize, Serialize};
use totum_contract::surface_b::ActionDigest;

use crate::ids;

/// Nome dell'evento di una richiesta di approvazione.
pub(crate) const PERMISSION_REQUEST: &str = "PermissionRequest";

/// Versione corrente della cornice.
pub(crate) const FRAME_VERSION: u32 = 1;

/// Lunghezza massima del corpo di una cornice.
pub(crate) const MAX_FRAME_BYTES: usize = 16 * 1024;

/// Segnale minimo attribuito a un'esecuzione.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SignalFrame {
    pub(crate) v: u32,
    pub(crate) event: String,
    pub(crate) session_id: String,
    pub(crate) pid: u32,
    pub(crate) cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) notification_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
    /// Impronta dell'azione eseguita (C2), presente solo per
    /// `PostToolUse` e `PostToolUseFailure`; l'adapter la confronta con
    /// quella dell'azione approvata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) digest: Option<ActionDigest>,
}

impl SignalFrame {
    /// Codifica la cornice in JSON compatto; `None` se supera il limite.
    pub(crate) fn encode(&self) -> Option<Vec<u8>> {
        encode(self)
    }
}

/// Azione richiesta dal runtime: descrizione e impronta, mai l'input dello
/// strumento.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RequestAction {
    pub(crate) description: String,
    pub(crate) digest: ActionDigest,
}

/// Cornice di `PermissionRequest`: unica cornice di una connessione che
/// resta aperta in attesa di una decisione.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RequestFrame {
    pub(crate) v: u32,
    pub(crate) event: String,
    pub(crate) session_id: String,
    pub(crate) pid: u32,
    pub(crate) cwd: String,
    pub(crate) action: RequestAction,
}

impl RequestFrame {
    pub(crate) fn encode(&self) -> Option<Vec<u8>> {
        encode(self)
    }

    /// Decodifica e valida la cornice; `None` se va scartata. La descrizione
    /// e l'impronta devono già rispettare le regole del contratto, perché
    /// l'adapter le inoltra tale e quali con `requestRaised`. La descrizione,
    /// che chi approva legge, non può contenere caratteri ingannevoli
    /// (`ids::is_shown_text`): l'hook li ha già sostituiti con spazi, e una
    /// cornice che li portasse ancora non è una cornice dell'hook di Totum.
    fn decode(body: &[u8]) -> Option<Self> {
        if body.len() > MAX_FRAME_BYTES {
            return None;
        }
        let frame: Self = serde_json::from_slice(body).ok()?;
        let RequestAction {
            description,
            digest,
        } = &frame.action;
        let well_formed = is_well_formed(
            frame.v,
            &frame.event,
            &frame.session_id,
            frame.pid,
            &frame.cwd,
        ) && frame.event == PERMISSION_REQUEST
            && ids::is_shown_text(description)
            && ids::is_sha256_hex(digest.as_str());
        well_formed.then_some(frame)
    }
}

/// Una cornice letta dal socket degli hook.
#[derive(Debug)]
pub(crate) enum HookFrame {
    /// Evento ordinario: la connessione si chiude subito dopo la cornice.
    Signal(SignalFrame),
    /// `PermissionRequest` con l'azione: la connessione resta aperta in
    /// attesa di una decisione dell'hub.
    Request(RequestFrame, UnixStream),
}

impl HookFrame {
    /// Decodifica una cornice e decide che fare della connessione `stream`.
    ///
    /// Un evento ordinario la chiude; `PermissionRequest` con `action` la
    /// tiene aperta. Una cornice da scartare chiude anche lei: un `v` diverso
    /// da 1, un campo non ammesso, `PermissionRequest` senza `action` oppure
    /// con un evento diverso, un tipo errato.
    pub(crate) fn decode(body: &[u8], stream: UnixStream) -> Option<Self> {
        if body.len() > MAX_FRAME_BYTES {
            return None;
        }
        if let Ok(signal) = serde_json::from_slice::<SignalFrame>(body) {
            let admitted = is_well_formed(
                signal.v,
                &signal.event,
                &signal.session_id,
                signal.pid,
                &signal.cwd,
            ) && signal.event != PERMISSION_REQUEST
                && (signal.digest.is_none() || crate::state::proves_execution(&signal.event))
                && signal
                    .digest
                    .as_ref()
                    .is_none_or(|digest| ids::is_sha256_hex(digest.as_str()));
            return admitted.then_some(Self::Signal(signal));
        }
        let request = RequestFrame::decode(body)?;
        Some(Self::Request(request, stream))
    }
}

/// Regole comuni alle due cornici.
fn is_well_formed(v: u32, event: &str, session_id: &str, pid: u32, cwd: &str) -> bool {
    v == FRAME_VERSION
        && pid > 0
        && !event.is_empty()
        && !cwd.is_empty()
        && ids::is_canonical_uuid(session_id)
}

/// Codifica in JSON compatto, entro il limite.
fn encode(frame: &impl Serialize) -> Option<Vec<u8>> {
    let body = serde_json::to_vec(frame).ok()?;
    (body.len() <= MAX_FRAME_BYTES).then_some(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    const S1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";
    const DIGEST: &str = "fef624c22d0aff5a51a7d5e4fa2771016cc2149e8ab40c452409d9ad45f3c1b5";

    fn frame() -> SignalFrame {
        SignalFrame {
            v: FRAME_VERSION,
            event: "PreToolUse".to_owned(),
            session_id: S1.to_owned(),
            pid: 4242,
            cwd: "/t/root".to_owned(),
            notification_type: None,
            reason: None,
            digest: None,
        }
    }

    fn request() -> RequestFrame {
        RequestFrame {
            v: FRAME_VERSION,
            event: PERMISSION_REQUEST.to_owned(),
            session_id: S1.to_owned(),
            pid: 4242,
            cwd: "/t/root".to_owned(),
            action: RequestAction {
                description: "Bash: printf totum-m5 > effect.txt".to_owned(),
                digest: ActionDigest::new(DIGEST).expect("impronta"),
            },
        }
    }

    /// Decodifica come fa il socket, con una connessione fittizia.
    fn decode(body: &[u8]) -> Option<HookFrame> {
        let (stream, _peer) = UnixStream::pair().expect("pair");
        HookFrame::decode(body, stream)
    }

    fn signal_of(decoded: Option<HookFrame>) -> SignalFrame {
        match decoded {
            Some(HookFrame::Signal(frame)) => frame,
            other => panic!("atteso un segnale, trovato {other:?}"),
        }
    }

    fn request_of(decoded: Option<HookFrame>) -> RequestFrame {
        match decoded {
            Some(HookFrame::Request(frame, _)) => frame,
            other => panic!("attesa una richiesta, trovato {other:?}"),
        }
    }

    #[test]
    fn the_signal_frame_round_trips_with_only_its_fields() {
        let body = frame().encode().expect("cornice");
        let text = String::from_utf8(body.clone()).expect("utf-8");
        assert_eq!(
            text,
            format!(
                "{{\"v\":1,\"event\":\"PreToolUse\",\"sessionId\":\"{S1}\",\"pid\":4242,\"cwd\":\"/t/root\"}}"
            )
        );
        assert_eq!(signal_of(decode(&body)), frame());
    }

    #[test]
    fn optional_signal_fields_appear_only_when_present() {
        let full = SignalFrame {
            notification_type: Some("permission_prompt".to_owned()),
            reason: Some("other".to_owned()),
            ..frame()
        };
        let body = full.encode().expect("cornice");
        let text = String::from_utf8(body.clone()).expect("utf-8");
        assert!(text.contains("\"notificationType\":\"permission_prompt\""));
        assert!(text.contains("\"reason\":\"other\""));
        assert_eq!(signal_of(decode(&body)), full);
    }

    #[test]
    fn only_the_post_tool_signals_carry_the_action_digest() {
        for event in ["PostToolUse", "PostToolUseFailure"] {
            let effect = SignalFrame {
                event: event.to_owned(),
                digest: Some(ActionDigest::new(DIGEST).expect("impronta")),
                ..frame()
            };
            let body = effect.encode().expect("cornice");
            let text = String::from_utf8(body.clone()).expect("utf-8");
            assert!(
                text.contains(&format!("\"digest\":\"{DIGEST}\"")),
                "{event}: {text}"
            );
            assert_eq!(signal_of(decode(&body)), effect, "{event}");
        }
        // Negli altri eventi il campo non è ammesso, e un'impronta non valida
        // si scarta come nella richiesta.
        let base = frame().encode().expect("cornice");
        let text = String::from_utf8(base.clone()).expect("utf-8");
        let cases = [
            text.replace(
                "\"pid\":4242",
                &format!("\"pid\":4242,\"digest\":\"{DIGEST}\""),
            ),
            "{\"v\":1,\"event\":\"PostToolUse\",\"sessionId\":\"0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01\",\"pid\":4242,\"cwd\":\"/t/root\",\"digest\":\"fef624c2\"}".to_owned(),
            "{\"v\":1,\"event\":\"PostToolUseFailure\",\"sessionId\":\"0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01\",\"pid\":4242,\"cwd\":\"/t/root\",\"digest\":42}".to_owned(),
        ];
        for case in &cases {
            assert!(decode(case.as_bytes()).is_none(), "{case}");
        }
        // Un segnale post-strumento senza impronta resta ammesso: l'hook non
        // ne ha una quando `tool_name` non è una stringa.
        let plain = SignalFrame {
            event: "PostToolUse".to_owned(),
            ..frame()
        };
        let body = plain.encode().expect("cornice");
        assert!(!String::from_utf8_lossy(&body).contains("digest"));
        assert_eq!(signal_of(decode(&body)), plain);
    }

    #[test]
    fn invalid_signal_frames_are_discarded_with_the_connection() {
        let base = frame().encode().expect("cornice");
        let text = String::from_utf8(base.clone()).expect("utf-8");
        let cases = [
            // Versione diversa da 1.
            text.replace("\"v\":1", "\"v\":2"),
            // Campo non ammesso.
            text.replace("\"pid\":4242", "\"pid\":4242,\"prompt\":\"x\""),
            // Campi obbligatori mancanti.
            text.replace("\"pid\":4242,", ""),
            text.replace("\"cwd\":\"/t/root\"", "\"cwd\":\"\""),
            // Tipi errati.
            text.replace("\"pid\":4242", "\"pid\":\"4242\""),
            text.replace("\"pid\":4242", "\"pid\":0"),
            text.replace("\"v\":1", "\"v\":\"1\""),
            // sessionId non canonico.
            text.replace(S1, "NOT-A-UUID"),
            "not json".to_owned(),
            "[1,2]".to_owned(),
            String::new(),
        ];
        for case in &cases {
            assert!(decode(case.as_bytes()).is_none(), "{case}");
        }
        assert!(decode(&vec![b' '; MAX_FRAME_BYTES + 1]).is_none());
        assert_eq!(signal_of(decode(&base)), frame());
    }

    #[test]
    fn oversized_frames_are_not_encoded() {
        let huge = SignalFrame {
            cwd: "x".repeat(MAX_FRAME_BYTES),
            ..frame()
        };
        assert!(huge.encode().is_none());
        let huge = RequestFrame {
            action: RequestAction {
                description: "x".repeat(MAX_FRAME_BYTES),
                digest: ActionDigest::new(DIGEST).expect("impronta"),
            },
            ..request()
        };
        assert!(huge.encode().is_none());
    }

    #[test]
    fn the_request_frame_carries_the_action_and_keeps_the_connection() {
        let body = request().encode().expect("cornice");
        let text = String::from_utf8(body.clone()).expect("utf-8");
        assert_eq!(
            text,
            format!(
                "{{\"v\":1,\"event\":\"PermissionRequest\",\"sessionId\":\"{S1}\",\"pid\":4242,\"cwd\":\"/t/root\",\"action\":{{\"description\":\"Bash: printf totum-m5 > effect.txt\",\"digest\":\"{DIGEST}\"}}}}"
            )
        );
        assert_eq!(request_of(decode(&body)), request());
    }

    #[test]
    fn a_request_frame_is_admitted_only_with_its_exact_shape() {
        let base = request().encode().expect("cornice");
        let text = String::from_utf8(base.clone()).expect("utf-8");
        let cases = [
            // Versione diversa da 1.
            text.replace("\"v\":1", "\"v\":2"),
            // `action` non è ammessa con un altro evento.
            text.replace("PermissionRequest", "PreToolUse"),
            // `action` manca.
            text.replace(",\"action\":{\"description\":\"Bash: printf totum-m5 > effect.txt\",\"digest\":\"fef624c22d0aff5a51a7d5e4fa2771016cc2149e8ab40c452409d9ad45f3c1b5\"}", ""),
            // Campo dell'azione mancante o in più.
            text.replace(",\"digest\"", ",\"extra\":\"x\",\"digest\""),
            text.replace(",\"digest\":\"fef624c22d0aff5a51a7d5e4fa2771016cc2149e8ab40c452409d9ad45f3c1b5\"", ""),
            // Campi facoltativi della cornice del segnale, qui non ammessi.
            text.replace("\"cwd\":\"/t/root\"", "\"cwd\":\"/t/root\",\"reason\":\"other\""),
            text.replace("\"cwd\":\"/t/root\"", "\"cwd\":\"/t/root\",\"notificationType\":\"x\""),
            // Un campo del payload che non deve mai attraversare il socket.
            text.replace("\"cwd\":\"/t/root\"", "\"cwd\":\"/t/root\",\"tool_input\":{\"command\":\"x\"}"),
            // Campi comuni non validi.
            text.replace("\"pid\":4242", "\"pid\":0"),
            text.replace(S1, "NOT-A-UUID"),
            // Descrizione vuota, con un carattere di controllo o troppo lunga.
            text.replace("Bash: printf totum-m5 > effect.txt", ""),
            text.replace("Bash: printf totum-m5 > effect.txt", "Bash: a\\nb"),
            text.replace(
                "Bash: printf totum-m5 > effect.txt",
                &"x".repeat(totum_contract::limits::MAX_SHORT_TEXT_CHARS + 1),
            ),
            // Descrizione con un carattere ingannevole: lo stesso criterio
            // con cui l'hook la neutralizza (controllo bidirezionale, larghezza
            // zero, separatore di riga).
            text.replace("Bash: printf totum-m5 > effect.txt", "Bash: a\\u202eb"),
            text.replace("Bash: printf totum-m5 > effect.txt", "Bash: a\\u200bb"),
            text.replace("Bash: printf totum-m5 > effect.txt", "Bash: a\\u2028b"),
            // Impronta: troppo corta, maiuscola, non esadecimale, non una stringa.
            text.replace(DIGEST, "fef624c2"),
            text.replace(DIGEST, &DIGEST.to_uppercase()),
            text.replace(DIGEST, &"g".repeat(64)),
            text.replace(DIGEST, "42"),
        ];
        for case in &cases {
            assert!(decode(case.as_bytes()).is_none(), "{case}");
        }
        assert_eq!(request_of(decode(&base)), request());
        // Una descrizione di 256 caratteri è ammessa, anche multibyte.
        for description in [
            "x".repeat(totum_contract::limits::MAX_SHORT_TEXT_CHARS),
            "\u{1D11E}".repeat(totum_contract::limits::MAX_SHORT_TEXT_CHARS),
        ] {
            let limit = format!(
                "{{\"v\":1,\"event\":\"PermissionRequest\",\"sessionId\":\"{S1}\",\"pid\":4242,\"cwd\":\"/t/root\",\"action\":{{\"description\":\"{}\",\"digest\":\"{DIGEST}\"}}}}",
                description
            );
            assert!(decode(limit.as_bytes()).is_some());
        }
    }

    #[test]
    fn a_permission_request_without_the_action_is_not_a_signal() {
        // In M4 `PermissionRequest` era un evento ordinario; da M5 la cornice
        // senza `action` si scarta.
        let mut signal = frame();
        signal.event = PERMISSION_REQUEST.to_owned();
        let body = signal.encode().expect("cornice");
        assert!(decode(&body).is_none());
    }
}
