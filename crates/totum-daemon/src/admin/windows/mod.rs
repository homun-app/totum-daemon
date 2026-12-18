//! Backend Windows degli endpoint locali: named pipe per account.
//!
//! Dal M3.3 il backend serve due endpoint, il canale amministrativo (D5.3) e
//! l'endpoint del controller di prova (AD-033), e si specializza sulla
//! tipologia ([`super::EndpointKind`]): cambiano il prefisso del nome e il
//! limite delle istanze; nome, DACL, istanze, cornice e verifiche dei due
//! estremi sono gli stessi e non sono duplicati.
//!
//! Il nome deriva dal SID del token, la DACL è esplicita e protetta su ogni
//! istanza e la prima creazione usa `FILE_FLAG_FIRST_PIPE_INSTANCE`. Non
//! esistono residui, evidenze o recupero: l'oggetto sparisce con l'ultimo
//! handle e un nome già occupato è un rifiuto senza rimozione.
//!
//! Il server verifica l'account del client impersonando la pipe dopo la
//! lettura del solo prefisso; il client verifica PID, token e percorso immagine
//! del processo server. Framing, limiti e scadenze restano quelli del canale
//! Unix.
//!
//! Dal D15 (AD-051) l'arresto ordinato passa di qui anche su Windows, dove un
//! processo senza console non riceve segnali: `shutdown` è servito come sul
//! socket e il listener esce dal ciclo di accettazione con un evento di
//! risveglio dell'I/O sovrapposto, perché la pipe sparisca con l'ultimo handle.

mod client;
mod endpoint;
pub(crate) mod frame;
mod name;
pub(crate) mod pipe;
mod security;
mod server;

#[cfg(test)]
mod tests;

pub(super) use super::error::AdminError;

pub use client::{
    admin_exchange, log_exchange, pairing_exchange, query_status, request_shutdown, status_endpoint,
};
pub(crate) use client::{expected_daemon_path, pipe_connect_error, verify_server};
pub(crate) use endpoint::PipeEndpoint;
pub(crate) use name::pipe_name;
pub(crate) use security::authenticate_client;
#[cfg(test)]
pub(crate) use security::is_impersonating;
pub use server::Listener;

fn timeout() -> AdminError {
    AdminError::Timeout {
        limit: super::EXCHANGE_TIMEOUT,
    }
}
