//! Backend Windows del canale amministrativo (D5.3): named pipe per account.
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

mod client;
mod frame;
mod name;
mod pipe;
mod security;
mod server;

#[cfg(test)]
mod tests;

pub(super) use super::error::AdminError;

pub use client::{query_status, status_endpoint};
pub use server::Listener;

fn timeout() -> AdminError {
    AdminError::Timeout {
        limit: super::EXCHANGE_TIMEOUT,
    }
}
