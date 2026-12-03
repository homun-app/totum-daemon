//! Descrittore di sicurezza della pipe: proprietario esplicito, DACL protetta
//! e un solo controllo completo per il SID dell'utente.
//!
//! Il descrittore è costruito da SDDL e passato in `SECURITY_ATTRIBUTES` a ogni
//! istanza della pipe: non esiste un percorso senza descrittore e la DACL non
//! viene allentata o riparata in caso di errore.

use std::fmt;

use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;

use crate::platform::SecurityDescriptor;

use super::AdminError;

/// Testo SDDL della pipe per il SID indicato.
pub(super) fn sddl_for(sid: &str) -> String {
    format!("O:{sid}D:P(A;;FA;;;{sid})")
}

/// Descrittore autorelativo trattenuto per la vita del listener.
pub(super) struct PipeSecurity {
    descriptor: SecurityDescriptor,
}

impl PipeSecurity {
    pub(super) fn new(sid: &str) -> Result<Self, AdminError> {
        let descriptor =
            SecurityDescriptor::from_sddl(&sddl_for(sid)).map_err(AdminError::Platform)?;
        Ok(Self { descriptor })
    }

    pub(super) fn attributes(&self) -> SECURITY_ATTRIBUTES {
        self.descriptor.attributes()
    }
}

impl fmt::Debug for PipeSecurity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PipeSecurity")
            .field("sddl", &"protetta, solo il SID dell'utente")
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SID: &str = "S-1-5-21-1111111111-2222222222-3333333333-1001";

    #[test]
    fn the_sddl_names_the_owner_a_protected_dacl_and_only_the_user() {
        assert_eq!(
            sddl_for(SID),
            "O:S-1-5-21-1111111111-2222222222-3333333333-1001\
             D:P(A;;FA;;;S-1-5-21-1111111111-2222222222-3333333333-1001)"
        );
        assert!(!sddl_for(SID).contains("WD"), "nessun Everyone");
        assert!(!sddl_for(SID).contains("BU"), "nessun Builtin Users");
    }

    #[test]
    fn the_descriptor_is_built_from_the_sddl() {
        assert!(PipeSecurity::new(SID).is_ok());
        assert!(PipeSecurity::new("not-a-sid").is_err());
    }
}
