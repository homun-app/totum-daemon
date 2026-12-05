//! Derivazione del nome della named pipe dal SID dell'account.
//!
//! Il nome è `\\.\pipe\<prefisso>-<SID>`, con un prefisso per ogni tipologia di
//! endpoint ([`EndpointKind`]): `totum-admin` per il canale amministrativo
//! (D5.3) e `totum-controller` per l'endpoint del controller (M3.3). Nessun
//! ambiente, argomento o percorso lo può spostare. La derivazione è pura e
//! testabile; il limite di 256 caratteri viene controllato prima della
//! creazione, senza troncare.

use std::ffi::OsString;

use crate::admin::EndpointKind;

use super::AdminError;

/// Limite del nome completo, terminatore escluso.
pub(super) const PIPE_NAME_LIMIT: usize = 256;

/// Lunghezza massima della forma testuale di un SID.
const SID_LIMIT: usize = 184;

/// Nome completo della pipe della tipologia per il SID indicato.
pub(crate) fn pipe_name(kind: EndpointKind, sid: &str) -> Result<OsString, AdminError> {
    if !valid_sid(sid) {
        return Err(AdminError::InvalidSid {
            detail: format!("{sid:?} non è una forma S-1-… composta da cifre e trattini"),
        });
    }
    compose(kind.pipe_prefix(), sid)
}

/// Compone il nome e applica il limite, senza troncare.
fn compose(prefix: &str, sid: &str) -> Result<OsString, AdminError> {
    let name = format!("{prefix}{sid}");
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
        let name = pipe_name(EndpointKind::Admin, SID).expect("SID valido");
        assert_eq!(name, OsString::from(format!(r"\\.\pipe\totum-admin-{SID}")));
    }

    #[test]
    fn the_controller_pipe_has_its_own_prefix_and_the_same_derivation() {
        let admin = pipe_name(EndpointKind::Admin, SID).expect("SID valido");
        let controller = pipe_name(EndpointKind::Controller, SID).expect("SID valido");
        assert_eq!(
            controller,
            OsString::from(format!(r"\\.\pipe\totum-controller-{SID}"))
        );
        assert_ne!(admin, controller, "i due endpoint non condividono il nome");
        assert_eq!(EndpointKind::Admin.pipe_prefix(), r"\\.\pipe\totum-admin-");
        assert_eq!(
            EndpointKind::Controller.pipe_prefix(),
            r"\\.\pipe\totum-controller-"
        );
    }

    #[test]
    fn the_name_limit_is_reported_without_truncation() {
        // Un SID reale non raggiunge 256 caratteri, ma il limite resta esplicito
        // e verificato sulla composizione, per entrambi i prefissi.
        for kind in [EndpointKind::Admin, EndpointKind::Controller] {
            let prefix = kind.pipe_prefix();
            let padded = "1".repeat(PIPE_NAME_LIMIT);
            match compose(prefix, &padded) {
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

            let accepted = "1".repeat(PIPE_NAME_LIMIT - prefix.len());
            assert!(compose(prefix, &accepted).is_ok());
        }
    }

    #[test]
    fn malformed_sids_are_refused() {
        for kind in [EndpointKind::Admin, EndpointKind::Controller] {
            for sid in [
                "",
                "S-1",
                "S-1-",
                "S-1--5",
                "S-1-5-abc",
                "s-1-5-18",
                "S-2-5-18",
            ] {
                assert!(
                    pipe_name(kind, sid).is_err(),
                    "{kind:?}: {sid:?} non deve essere accettato"
                );
            }
        }
    }
}
