//! Canale amministrativo locale per account (D5.1 su macOS, D5.2 su Linux,
//! D5.3 su Windows).
//!
//! Il modulo implementa **un solo endpoint** per account: `admin.sock`, un
//! socket di dominio Unix nella radice verificata su macOS e Linux, e una named
//! pipe `\\.\pipe\totum-admin-<SID>` derivata dal token su Windows. Ogni frame
//! è un prefisso di lunghezza unsigned a 32 bit big-endian seguito da un
//! documento JSON UTF-8 del crate [`totum_contract`]: il prefisso è trasporto,
//! non envelope.
//!
//! Regole:
//!
//! - solo `getStatus` della superficie A è servito, con la versione di lavoro
//!   del contratto e la correlazione con l'identificatore della richiesta; dal
//!   M2.3 il rapporto porta il riepilogo dell'hub residente (AD-030), letto da
//!   una cella che il thread dell'hub aggiorna e che qui si copia senza mai
//!   attendere l'hub;
//! - la lunghezza è validata prima di allocare il corpo: zero e valori oltre
//!   [`totum_contract::MAX_MESSAGE_BYTES`] sono rifiutati;
//! - entrambi gli estremi verificano l'account dell'altro: UID del peer su
//!   macOS e Linux, SID del token del client impersonato dal server e processo
//!   più token del server ispezionati dal client su Windows. Un account diverso
//!   o una verifica impossibile chiude la connessione. Due processi dello stesso
//!   account restano indistinguibili: l'identità è dell'account, non
//!   dell'eseguibile;
//! - la scoperta del client è in sola lettura: nessuna directory, file, ACL o
//!   pipe viene creata, `state.lock` non viene aperto e nessun servizio parte;
//! - su Unix un endpoint residuo viene rimosso soltanto sotto il lock, se
//!   esiste l'evidenza persistita della sua creazione da parte di Totum e se
//!   tipo, proprietario, protezioni e sonda coincidono. Su Windows non esistono
//!   residui, evidenze o recupero: la prima istanza usa
//!   `FILE_FLAG_FIRST_PIPE_INSTANCE` e un nome già occupato è un rifiuto senza
//!   rimozione;
//! - lo scambio è limitato nel tempo complessivo e le connessioni servite sono
//!   limitate; un client lento o malformato non arresta il daemon.

mod error;
mod protocol;
mod status;

#[cfg(unix)]
mod client;
#[cfg(unix)]
mod endpoint;
#[cfg(unix)]
mod frame;
#[cfg(unix)]
mod server;
#[cfg(unix)]
#[cfg(test)]
mod tests;

#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use client::{query_status, status_endpoint};
pub use error::AdminError;
#[cfg(unix)]
pub use server::Listener;
pub use status::Status;
pub use totum_contract::surface_a::{
    AdapterSummary, AdapterSummaryState, HubSummary, HubSummaryState, SessionCounts,
    SessionStateCount,
};
pub use totum_contract::{IdentityState, StatusReport};
#[cfg(windows)]
pub use windows::Listener;
#[cfg(windows)]
pub use windows::{query_status, status_endpoint};

use std::time::Duration;

/// Nome del socket amministrativo nella radice di stato per account.
///
/// Esiste soltanto su macOS e Linux: su Windows l'indirizzo è il nome della
/// pipe, derivato dal SID e non da un percorso.
pub const SOCKET_FILE: &str = "admin.sock";

/// Nome dell'evidenza persistita della creazione del socket.
///
/// Formato `totum-admin-sock v1 <dispositivo> <inode>\n`, al massimo 128 byte;
/// esiste soltanto mentre esiste il socket che descrive. Non esiste su Windows.
pub const EVIDENCE_FILE: &str = "admin.sock.evidence";

/// Limite totale di uno scambio richiesta/risposta, dalla connessione alla
/// chiusura. Vale anche per un peer che invia i byte lentamente.
pub const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(5);

/// Numero massimo di connessioni servite contemporaneamente. Le connessioni in
/// eccesso vengono chiuse subito, senza coda applicativa illimitata.
pub const MAX_CONNECTIONS: usize = 8;
