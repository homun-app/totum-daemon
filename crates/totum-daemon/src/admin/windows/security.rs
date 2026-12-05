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
/// La revoca è affidata a un guard ([`Impersonation`]), così vale in ogni
/// esito della verifica e anche durante un unwind. Se `RevertToSelf` fallisce,
/// il thread resterebbe nel contesto del client — la documentazione Microsoft
/// lo giudica inaccettabile —: la connessione si chiude, l'istanza viene
/// ritirata e il thread che la serviva termina, e nessun codice del daemon
/// prosegue sotto il token del client. Una verifica fallita è un errore per il
/// chiamante, che chiude la connessione senza rispondere.
pub(crate) fn authenticate_client(pipe: &Pipe, expected: &str) -> Result<(), AdminError> {
    let impersonation = Impersonation::begin(pipe)?;
    let outcome = thread_token_user();
    impersonation.end()?;
    match outcome {
        Ok(actual) if actual == expected => Ok(()),
        Ok(actual) => Err(AdminError::ForeignClientSid {
            expected: expected.to_owned(),
            actual: Some(actual),
        }),
        Err(detail) => Err(AdminError::PeerUnavailable { detail }),
    }
}

/// Impersonazione dell'ultimo client che ha scritto sulla pipe, in corso sul
/// thread corrente.
///
/// Finisce con [`Self::end`] e, in ogni caso, quando il guard esce di ambito:
/// un unwind che attraversa il punto in cui il thread è impersonato trova
/// comunque il `Drop`, e la revoca non dipende dal fatto che la verifica
/// riesca, fallisca o venga interrotta.
struct Impersonation<'a> {
    /// L'istanza della connessione: è quella che viene ritirata se la revoca
    /// fallisce.
    pipe: &'a Pipe,
    /// Vero finché il thread impersona.
    active: bool,
}

impl<'a> Impersonation<'a> {
    /// Impersona il client dell'ultimo messaggio letto dalla pipe. Se fallisce,
    /// il client non è impersonato e nessuna richiesta viene eseguita.
    fn begin(pipe: &'a Pipe) -> Result<Self, AdminError> {
        // SAFETY: l'handle è un'istanza connessa e un messaggio è già stato letto.
        if unsafe { ImpersonateNamedPipeClient(pipe.raw()) } == 0 {
            return Err(AdminError::PeerUnavailable {
                detail: format!("impersonazione del client fallita: {}", pipe::last_error()),
            });
        }
        Ok(Self { pipe, active: true })
    }

    /// Revoca l'impersonazione. `Err` — con l'istanza già ritirata — se il
    /// thread resta nel contesto del client.
    fn end(mut self) -> Result<(), AdminError> {
        let reverted = self.revert();
        // Il `Drop` non ripete una revoca già tentata.
        self.active = false;
        reverted
    }

    /// Revoca l'impersonazione; se non riesce, ritira l'istanza: il thread non
    /// deve servire altre connessioni finché porta il token del client.
    fn revert(&mut self) -> Result<(), AdminError> {
        // SAFETY: l'impersonazione è quella iniziata da `begin`;
        // `RevertToSelf` revoca quella del thread corrente.
        if unsafe { RevertToSelf() } != 0 {
            return Ok(());
        }
        self.pipe.retire();
        Err(AdminError::ImpersonationKept {
            detail: pipe::last_error().to_string(),
        })
    }
}

impl Drop for Impersonation<'_> {
    fn drop(&mut self) {
        if self.active
            && let Err(error) = self.revert()
        {
            eprintln!("totum-daemon: {error}; il thread che serviva l'istanza termina");
        }
    }
}

/// SID dell'utente del token di impersonazione del thread corrente.
fn thread_token_user() -> Result<String, String> {
    let token =
        thread_token().map_err(|error| format!("token del client non disponibile: {error}"))?;
    crate::platform::token_user_sid(token.as_raw_handle())
}

/// Token di impersonazione del thread corrente, aperto in lettura.
fn thread_token() -> std::io::Result<OwnedHandle> {
    let mut token = ptr::null_mut();
    // SAFETY: il thread corrente è un handle valido; il token va chiuso dal guard.
    if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) } == 0 {
        return Err(pipe::last_error());
    }
    // SAFETY: il token è stato aperto sopra e non è usato altrove.
    Ok(unsafe { OwnedHandle::from_raw_handle(token) })
}

/// Vero se il thread corrente sta impersonando un client. Per le prove.
#[cfg(test)]
pub(crate) fn is_impersonating() -> bool {
    thread_token().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin::Lead;
    use std::ffi::OsString;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::thread;
    use std::time::{Duration, Instant};

    use super::super::endpoint::PipeEndpoint;
    use super::super::frame;
    use super::super::pipe::Pipe;

    const SID: &str = "S-1-5-21-1111111111-2222222222-3333333333-1001";
    const PATIENCE: Duration = Duration::from_secs(5);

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

    /// Il guard revoca l'impersonazione anche quando, sotto impersonazione, il
    /// codice va in panico: l'unwind attraversa il suo `Drop`. Il server segue
    /// l'ordine del servizio — primo byte, prefisso, impersonazione, corpo — e
    /// legge il frame del client fino in fondo, così la scrittura sovrapposta
    /// del client si conclude.
    #[test]
    fn the_impersonation_is_revoked_even_during_an_unwind() {
        assert!(!is_impersonating(), "il thread della prova non impersona");
        let name: OsString = format!(
            r"\\.\pipe\totum-test-security-{}-unwind",
            std::process::id()
        )
        .into();
        let endpoint = PipeEndpoint::bind_test_name(name, 1).expect("pipe di prova");
        let client_name = endpoint.path().to_path_buf();
        let pipes = endpoint.instances().expect("istanze");
        let server = thread::spawn(move || {
            let pipe = pipes.into_iter().next().expect("una istanza");
            pipe.connect().expect("connessione del client");
            let deadline = Instant::now() + PATIENCE;
            let lead =
                frame::await_first_byte(&pipe, Some(PATIENCE)).expect("il primo byte del client");
            let Lead::Byte(first) = lead else {
                panic!("il client ha iniziato un frame: {lead:?}");
            };
            frame::read_header_after(&pipe, first, deadline).expect("prefisso del frame letto");

            // Sotto impersonazione il codice va in panico: l'unwind
            // attraversa il guard.
            let unwound = catch_unwind(AssertUnwindSafe(|| {
                let _impersonation =
                    Impersonation::begin(&pipe).expect("impersonazione del client");
                assert!(is_impersonating(), "il thread impersona il client");
                panic!("guasto sintetico sotto impersonazione");
            }));
            assert!(unwound.is_err(), "il panico attraversa il guard");

            frame::read_body(&pipe, 2, deadline).expect("corpo del frame letto");
            is_impersonating()
        });

        let client = Pipe::open(client_name.as_os_str()).expect("client collegato");
        frame::write_document(&client, b"{}", Instant::now() + PATIENCE).expect("frame scritto");
        let still_impersonating = server.join().expect("thread del server");
        assert!(
            !still_impersonating,
            "dopo l'unwind il thread non impersona più il client"
        );
    }
}
