//! Riconoscimento del controller dopo l'handshake (D13 P2).
//!
//! L'handshake prova il possesso della chiave presentata; il riconoscimento
//! dice se quella chiave appartiene a un controller associato. La ricerca è
//! per SPKI compresso nel registro dei controller:
//!
//! - voce attiva → il controller è autenticato;
//! - voce revocata (o in qualunque altro stato non attivo) → l'hub scrive un
//!   solo documento `appError` con codice `revoked` e chiude, senza contenuti;
//! - chiave assente, non registrata o certificato non P-256 → chiusura in
//!   silenzio, nessun byte applicativo.
//!
//! Il documento `appError` è del canale e non della superficie B, che non ha
//! un messaggio d'errore: è un oggetto JSON in un frame della stessa cornice
//! dei messaggi e non porta nulla oltre al codice. Il modulo è puro: chi
//! chiama decide quando chiudere la sessione.

use std::io::{self, Write};

use serde::Serialize;

use super::cert::COMPRESSED_KEY_BYTES;
use crate::controller_registry::{ControllerState, Registry};

/// Tipo del documento di rifiuto applicativo.
pub const APP_ERROR_TYPE: &str = "appError";
/// Codice del rifiuto per una voce revocata o sospesa.
pub const REVOKED_CODE: &str = "revoked";
/// Versione dello schema del documento di rifiuto.
pub const APP_ERROR_SCHEMA_VERSION: u64 = 1;

/// Esito del riconoscimento della chiave presentata.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Recognition<'a> {
    /// Il controller è associato e attivo.
    Active {
        /// Identificativo della voce.
        id: &'a str,
    },
    /// La voce esiste ma non è attiva: rifiuto `revoked` e chiusura.
    Revoked {
        /// Identificativo della voce.
        id: &'a str,
    },
    /// Chiave sconosciuta o certificato inutilizzabile: silenzio.
    Unknown,
}

/// Riconosce la chiave del controller nel registro.
pub fn recognize<'a>(
    registry: &'a Registry,
    spki: Option<[u8; COMPRESSED_KEY_BYTES]>,
) -> Recognition<'a> {
    let Some(spki) = spki else {
        return Recognition::Unknown;
    };
    let Some(controller) = registry.by_public_key(&hex_lower(&spki)) else {
        return Recognition::Unknown;
    };
    match controller.state {
        ControllerState::Active => Recognition::Active { id: &controller.id },
        _ => Recognition::Revoked { id: &controller.id },
    }
}

#[derive(Serialize)]
struct AppError<'a> {
    #[serde(rename = "schemaVersion")]
    schema_version: u64,
    #[serde(rename = "type")]
    kind: &'static str,
    code: &'a str,
}

/// Documento del rifiuto applicativo, senza cornice.
pub fn refusal_document(code: &str) -> Vec<u8> {
    serde_json::to_vec(&AppError {
        schema_version: APP_ERROR_SCHEMA_VERSION,
        kind: APP_ERROR_TYPE,
        code,
    })
    .expect("il documento di rifiuto è serializzabile")
}

/// Scrive il rifiuto applicativo in un frame e svuota il flusso.
///
/// Va chiamato soltanto dopo un handshake riuscito: prima
/// dell'autenticazione nessun byte applicativo può lasciare l'hub. La
/// chiusura della sessione resta al chiamante, che non deve inviare altro né
/// attendere una risposta.
pub fn refuse(session: &mut impl Write, code: &str) -> io::Result<()> {
    let document = refusal_document(code);
    totum_contract::frame::write_frame(session, &document).map_err(io::Error::other)
}

/// Esadecimale minuscolo, la forma delle chiavi nel registro.
fn hex_lower(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(char::from(DIGITS[usize::from(byte >> 4)]));
        text.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller_registry::Controller;

    fn spki(first: u8) -> [u8; COMPRESSED_KEY_BYTES] {
        let mut bytes = [0x11u8; COMPRESSED_KEY_BYTES];
        bytes[0] = first;
        bytes
    }

    fn registry_with(
        id: &str,
        state: ControllerState,
        key: [u8; COMPRESSED_KEY_BYTES],
    ) -> Registry {
        let mut controller = Controller::new(id, "Telefono").expect("voce valida");
        controller.state = state;
        controller.public_key = Some(hex_lower(&key));
        let mut registry = Registry::empty();
        registry.insert(controller).expect("voce inserita");
        registry
    }

    #[test]
    fn keys_are_recognized_by_state() {
        let active = registry_with("c-active", ControllerState::Active, spki(0x02));
        assert_eq!(
            recognize(&active, Some(spki(0x02))),
            Recognition::Active { id: "c-active" }
        );
        assert_eq!(recognize(&active, Some(spki(0x03))), Recognition::Unknown);
        assert_eq!(recognize(&active, None), Recognition::Unknown);

        let revoked = registry_with("c-revoked", ControllerState::Revoked, spki(0x03));
        assert_eq!(
            recognize(&revoked, Some(spki(0x03))),
            Recognition::Revoked { id: "c-revoked" }
        );
    }

    #[test]
    fn the_refusal_is_a_single_framed_app_error() {
        let document = refusal_document(REVOKED_CODE);
        assert_eq!(
            document.as_slice(),
            br#"{"schemaVersion":1,"type":"appError","code":"revoked"}"#
        );
        let mut framed = Vec::new();
        refuse(&mut framed, REVOKED_CODE).expect("rifiuto scritto");
        let length = u32::try_from(document.len()).expect("lunghezza");
        assert_eq!(&framed[..4], &length.to_be_bytes());
        assert_eq!(&framed[4..], document.as_slice());
    }
}
