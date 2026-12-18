//! Limiti di lavoro dei contratti A, B e C.
//!
//! Sono parametri di lavoro, non valori di prodotto già misurati: servono a
//! rendere finiti gli input esterni e potranno cambiare dopo i primi
//! esperimenti. Ogni limite è espresso in byte per gli identificatori e in
//! caratteri per i testi.

use crate::error::ValidationError;
use crate::ids::InvalidValue;

/// Dimensione massima di un messaggio codificato, envelope compreso.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// Lunghezza massima in byte di un identificatore o di una capability.
pub const MAX_ID_BYTES: usize = 128;

/// Lunghezza massima in byte di un'etichetta di versione di prodotto o runtime.
pub const MAX_VERSION_LABEL_BYTES: usize = 64;

/// Lunghezza massima in byte di un'impronta dell'hub.
pub const MAX_FINGERPRINT_BYTES: usize = 128;

/// Lunghezza massima in byte dell'impronta di un'azione strutturata.
pub const MAX_DIGEST_BYTES: usize = 128;

/// Lunghezza minima in caratteri esadecimali di un'impronta di azione.
pub const MIN_DIGEST_CHARS: usize = 16;

/// Numero massimo di caratteri di un dettaglio di errore redatto.
pub const MAX_DETAIL_CHARS: usize = 512;

/// Numero massimo di caratteri di un'etichetta breve (progetto, riassunto).
pub const MAX_SHORT_TEXT_CHARS: usize = 256;

/// Numero massimo di caratteri di un testo di risposta a una richiesta di input.
pub const MAX_REPLY_TEXT_CHARS: usize = 4096;

/// Numero massimo di capability dichiarate in un handshake o in una sessione.
/// È anche il limite delle capability dichiarate assenti in una sessione.
pub const MAX_DECLARED_CAPABILITIES: usize = 64;

/// Numero massimo di istanze runtime in un risultato di discovery.
pub const MAX_DISCOVERED_RUNTIMES: usize = 64;

/// Numero massimo di progetti in un risultato di discovery.
pub const MAX_DISCOVERED_PROJECTS: usize = 256;

/// Numero massimo di sessioni in un risultato di discovery.
pub const MAX_DISCOVERED_SESSIONS: usize = 512;

/// Numero massimo di sessioni nominate da un avviso di discovery (M5.1).
pub const MAX_HINTED_SESSIONS: usize = 256;

/// Numero massimo di adapter nel riepilogo dell'hub di uno `statusReport`.
pub const MAX_SUMMARY_ADAPTERS: usize = 16;

/// Voci massime di un elenco dei controller (D14).
pub const MAX_LISTED_CONTROLLERS: usize = 64;

/// Destinazioni massime elencate per controller (D14).
pub const MAX_LISTED_DESTINATIONS: usize = 16;

/// Record massimi restituiti da un `logRecords` (D16): è anche il valore
/// massimo di `limit` in un `readLog`.
pub const MAX_LOG_RECORDS: u32 = 500;

/// Record che un `readLog` restituisce quando `limit` manca (D16).
pub const DEFAULT_LOG_RECORDS: u32 = 200;

/// Lunghezza massima in byte del codice di un record del log (D16): la stessa
/// regola dei codici stabili di D10.
pub const MAX_LOG_CODE_BYTES: usize = 64;

/// Lunghezza massima in byte del cursore opaco di uno stream (M3.1).
pub const MAX_CURSOR_BYTES: usize = 128;

/// Numero massimo di documenti in una parte di `streamSnapshot` (M3.1).
pub const MAX_SNAPSHOT_EVENTS: usize = 32;

/// Lunghezza massima in byte della directory di lavoro di un `sessionStart`
/// (N1, AD-059): il solo percorso della superficie C.
pub const MAX_CWD_BYTES: usize = 4096;

/// Progetti massimi in un `projectList` (N1, AD-059).
pub const MAX_LISTED_PROJECTS: usize = 64;

/// Agenti massimi elencati per progetto in un `projectList` (N1, AD-059).
pub const MAX_PROJECT_AGENTS: usize = 16;

/// Valore massimo di una componente di versione.
pub const MAX_VERSION_COMPONENT: u16 = 999;

pub(crate) fn check_len(field: &str, found: usize, limit: usize) -> Result<(), ValidationError> {
    if found > limit {
        return Err(ValidationError::LimitExceeded {
            field: field.to_string(),
            limit,
            found,
        });
    }
    Ok(())
}

pub(crate) fn validate_chars(
    field: &str,
    value: &str,
    max_chars: usize,
    allow_linebreaks: bool,
) -> Result<(), ValidationError> {
    let found = value.chars().count();
    check_len(field, found, max_chars)?;
    for character in value.chars() {
        let permitted_break = allow_linebreaks && matches!(character, '\n' | '\r' | '\t');
        if character.is_control() && !permitted_break {
            return Err(ValidationError::invalid(
                field,
                "contains a control character",
            ));
        }
    }
    Ok(())
}

pub(crate) fn validate_short_text(field: &str, value: &str) -> Result<(), ValidationError> {
    if value.is_empty() {
        return Err(ValidationError::invalid(field, "must not be empty"));
    }
    validate_chars(field, value, MAX_SHORT_TEXT_CHARS, false)
}

/// Regola di lavoro degli identificatori, applicata a un nome che viaggia
/// come testo e non come tipo dedicato: non vuoto, entro
/// [`MAX_ID_BYTES`] e con i soli caratteri ammessi.
pub(crate) fn validate_identifier(field: &str, value: &str) -> Result<(), ValidationError> {
    if value.is_empty() {
        return Err(ValidationError::invalid(field, "must not be empty"));
    }
    check_len(field, value.len(), MAX_ID_BYTES)?;
    let valid = value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'));
    if !valid {
        return Err(ValidationError::invalid(
            field,
            "contains characters outside [A-Za-z0-9._:-]",
        ));
    }
    Ok(())
}

/// Regola di lavoro del codice di un record del log (D16), la stessa di D10:
/// una lettera minuscola, poi lettere minuscole, cifre e i separatori `.`,
/// `-` e `_`, entro [`MAX_LOG_CODE_BYTES`]. Un codice è una classe di evento,
/// non un messaggio: non può portare spazi né testo libero.
pub(crate) fn validate_log_code(field: &str, value: &str) -> Result<(), ValidationError> {
    let mut bytes = value.bytes();
    if !bytes.next().is_some_and(|byte| byte.is_ascii_lowercase()) {
        return Err(ValidationError::invalid(
            field,
            "must start with a lowercase letter",
        ));
    }
    check_len(field, value.len(), MAX_LOG_CODE_BYTES)?;
    if !bytes.all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-' | b'_')
    }) {
        return Err(ValidationError::invalid(
            field,
            "contains characters outside [a-z0-9._-]",
        ));
    }
    Ok(())
}

/// Regola di lavoro del cursore opaco di uno stream (M3.1): da 1 a
/// [`MAX_CURSOR_BYTES`] byte ASCII stampabili, senza spazi. Il contratto non
/// lo interpreta: lo emette e lo verifica l'hub.
pub(crate) fn check_cursor(value: &str) -> Result<(), InvalidValue> {
    let refused = |reason: &'static str| InvalidValue {
        field: "StreamCursor",
        reason,
    };
    if value.is_empty() {
        return Err(refused("must not be empty"));
    }
    if value.len() > MAX_CURSOR_BYTES {
        return Err(refused("is longer than the working limit"));
    }
    if !value.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(refused(
            "contains characters outside the printable ASCII range, without spaces",
        ));
    }
    Ok(())
}

pub(crate) fn validate_reply_text(field: &str, value: &str) -> Result<(), ValidationError> {
    if value.is_empty() {
        return Err(ValidationError::invalid(field, "must not be empty"));
    }
    validate_chars(field, value, MAX_REPLY_TEXT_CHARS, true)
}

/// Regola di lavoro della directory di lavoro di un `sessionStart` (N1,
/// AD-059): assoluta, al più [`MAX_CWD_BYTES`] byte e senza NUL. Il limite è
/// in byte, come quello degli identificatori. È un controllo di forma: che
/// `cwd` stia sotto la propria radice osservata lo verifica l'adapter.
///
/// «Assoluto» segue la forma di Unix oppure quella di Windows — la radice
/// `/`, un disco `C:\` oppure `C:/`, un percorso UNC `\\server\share` — ed è
/// la stessa regola su ogni piattaforma, come quella del percorso del
/// binario nell'avvio automatico di D3 P9: non usa `Path::is_absolute`, che
/// dipende dal sistema ospite. Un percorso senza radice, relativo a un disco
/// (`C:relative`) oppure ancorato al disco corrente (`\radice`) è rifiutato.
pub(crate) fn validate_cwd(field: &str, value: &str) -> Result<(), ValidationError> {
    if value.is_empty() {
        return Err(ValidationError::invalid(field, "must not be empty"));
    }
    check_len(field, value.len(), MAX_CWD_BYTES)?;
    if value.bytes().any(|byte| byte == 0) {
        return Err(ValidationError::invalid(field, "contains a NUL byte"));
    }
    if !is_absolute_path(value) {
        return Err(ValidationError::invalid(field, "must be absolute"));
    }
    Ok(())
}

/// Vero se il percorso è assoluto nella forma di Unix oppure di Windows.
fn is_absolute_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.first() == Some(&b'/') {
        return true;
    }
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    let unc = matches!(bytes, [b'\\', b'\\', third, ..] if !matches!(third, b'\\' | b'/'));
    drive || unc
}

pub(crate) fn validate_detail(field: &str, value: &str) -> Result<(), ValidationError> {
    if value.is_empty() {
        return Err(ValidationError::invalid(field, "must not be empty"));
    }
    validate_chars(field, value, MAX_DETAIL_CHARS, true)
}

pub(crate) fn validate_version_label(field: &str, value: &str) -> Result<(), ValidationError> {
    if value.is_empty() {
        return Err(ValidationError::invalid(field, "must not be empty"));
    }
    check_len(field, value.len(), MAX_VERSION_LABEL_BYTES)?;
    let valid = value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'+' | b'-' | b'_'));
    if !valid {
        return Err(ValidationError::invalid(
            field,
            "contains characters outside [A-Za-z0-9.+-_]",
        ));
    }
    Ok(())
}
