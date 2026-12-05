//! Descrittore di sicurezza della pipe: proprietario esplicito, DACL protetta
//! e un solo controllo completo per il SID dell'utente.
//!
//! Il descrittore è costruito da SDDL e passato in `SECURITY_ATTRIBUTES` a ogni
//! istanza della pipe: non esiste un percorso senza descrittore e la DACL non
//! viene allentata o riparata in caso di errore.
//!
//! La stessa DACL è applicata alle pipe di entrambi gli endpoint del daemon,
//! amministrativo (D5.3) e del controller (M3.3), e la verifica del client con
//! l'impersonazione è la stessa per i due: è qui che vive, dal M3.3.

use std::fmt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;

use windows_sys::Win32::Security::{RevertToSelf, SECURITY_ATTRIBUTES, TOKEN_QUERY};
use windows_sys::Win32::System::Pipes::ImpersonateNamedPipeClient;
use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};

use crate::platform::SecurityDescriptor;

use super::AdminError;
use super::pipe::{self, Pipe};

/// Testo SDDL della pipe per il SID indicato.
pub(super) fn sddl_for(sid: &str) -> String {
    format!("O:{sid}D:P(A;;FA;;;{sid})")
}

/// Descrittore autorelativo trattenuto per la vita del listener.
pub(crate) struct PipeSecurity {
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

/// Verifica l'account del client: lo impersona, ne legge il SID e revoca sempre
/// l'impersonazione.
///
/// `ImpersonateNamedPipeClient` riguarda l'ultimo messaggio letto dalla pipe:
/// richiede che un messaggio sia già stato letto dalla connessione, e il
/// chiamante legge prima il solo prefisso di lunghezza, così nessun corpo è
/// allocato prima della verifica. L'impersonazione riesce senza
/// `SeImpersonatePrivilege` quando l'identità autenticata del client coincide
/// con quella del daemon e fallisce per un'altra identità.
///
/// `RevertToSelf` segue in ogni caso, anche quando la verifica fallisce: la
/// documentazione avverte che dopo un fallimento le richieste verrebbero
/// eseguite nel contesto del daemon, e quel percorso non esiste nel codice. Una
/// verifica fallita è un errore per il chiamante, che chiude la connessione
/// senza rispondere.
pub(crate) fn authenticate_client(pipe: &Pipe, expected: &str) -> Result<(), AdminError> {
    // SAFETY: l'handle è un'istanza connessa e un messaggio è già stato letto.
    if unsafe { ImpersonateNamedPipeClient(pipe.raw()) } == 0 {
        return Err(AdminError::PeerUnavailable {
            detail: format!("impersonazione del client fallita: {}", pipe::last_error()),
        });
    }
    let outcome = thread_token_user();
    // SAFETY: il thread è impersonato dalla chiamata riuscita; l'impersonazione
    // va revocata in ogni esito, prima di proseguire.
    unsafe {
        RevertToSelf();
    }
    match outcome {
        Ok(actual) if actual == expected => Ok(()),
        Ok(actual) => Err(AdminError::ForeignClientSid {
            expected: expected.to_owned(),
            actual: Some(actual),
        }),
        Err(detail) => Err(AdminError::PeerUnavailable { detail }),
    }
}

/// SID dell'utente del token di impersonazione del thread corrente.
fn thread_token_user() -> Result<String, String> {
    let mut token = ptr::null_mut();
    // SAFETY: il thread è impersonato; il token va chiuso dal guard.
    if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) } == 0 {
        return Err(format!(
            "token del client non disponibile: {}",
            pipe::last_error()
        ));
    }
    // SAFETY: il token è stato aperto sopra e non è usato altrove.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    crate::platform::token_user_sid(token.as_raw_handle())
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
