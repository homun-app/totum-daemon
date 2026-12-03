//! Derivazione del nome della named pipe dal SID dell'account.
//!
//! Il nome è `\\.\pipe\totum-admin-<SID>`: nessun ambiente, argomento o
//! percorso lo può spostare. La derivazione è pura e testabile; il limite di
//! 256 caratteri viene controllato prima della creazione, senza troncare.

use std::ffi::OsString;

use super::AdminError;

/// Prefisso locale della pipe amministrativa.
pub(super) const PIPE_PREFIX: &str = r"\\.\pipe\totum-admin-";

/// Limite del nome completo, terminatore escluso.
pub(super) const PIPE_NAME_LIMIT: usize = 256;

/// Lunghezza massima della forma testuale di un SID.
const SID_LIMIT: usize = 184;

/// Nome completo della pipe per il SID indicato.
pub(super) fn pipe_name(sid: &str) -> Result<OsString, AdminError> {
    if !valid_sid(sid) {
        return Err(AdminError::InvalidSid {
            detail: format!("{sid:?} non è una forma S-1-… composta da cifre e trattini"),
        });
    }
    compose(sid)
}

/// Compone il nome e applica il limite, senza troncare.
fn compose(sid: &str) -> Result<OsString, AdminError> {
    let name = format!("{PIPE_PREFIX}{sid}");
    let characters = name.chars().count();
    if characters > PIPE_NAME_LIMIT {
        return Err(AdminError::NameTooLong {
            name,
            characters,
            limit: PIPE_NAME_LIMIT,
        });
    }
    Ok(OsString::from(name))
}

/// Forma testuale di un SID: `S-1-` seguito da componenti numeriche.
fn valid_sid(sid: &str) -> bool {
    if sid.len() > SID_LIMIT || !sid.starts_with("S-1-") {
        return false;
    }
    sid.split('-').all(|part| {
        part == "S" || (!part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SID: &str = "S-1-5-21-1111111111-2222222222-3333333333-1001";

    #[test]
    fn the_name_is_derived_from_the_sid_without_any_environment() {
        let name = pipe_name(SID).expect("SID valido");
        assert_eq!(name, OsString::from(format!(r"\\.\pipe\totum-admin-{SID}")));
    }

    #[test]
    fn the_name_limit_is_reported_without_truncation() {
        // Un SID reale non raggiunge 256 caratteri, ma il limite resta esplicito
        // e verificato sulla composizione.
        let padded = "1".repeat(PIPE_NAME_LIMIT);
        match compose(&padded) {
            Err(AdminError::NameTooLong {
                characters,
                limit,
                name,
            }) => {
                assert!(characters > limit);
                assert_eq!(limit, PIPE_NAME_LIMIT);
                assert!(name.ends_with(&padded), "il nome non deve essere troncato");
            }
            other => panic!("atteso NameTooLong, osservato {other:?}"),
        }

        let accepted = "1".repeat(PIPE_NAME_LIMIT - PIPE_PREFIX.len());
        assert!(compose(&accepted).is_ok());
    }

    #[test]
    fn malformed_sids_are_refused() {
        for sid in [
            "",
            "S-1",
            "S-1-",
            "S-1--5",
            "S-1-5-abc",
            "s-1-5-18",
            "S-2-5-18",
        ] {
            assert!(pipe_name(sid).is_err(), "{sid:?} non deve essere accettato");
        }
    }
}
