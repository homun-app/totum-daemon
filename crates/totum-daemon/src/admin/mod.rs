//! Canale amministrativo locale per account (D5.1 su macOS, D5.2 su Linux).
//!
//! Il modulo implementa **un solo endpoint** nella radice di stato verificata:
//! `admin.sock`, un socket di dominio Unix creato dal daemon dopo il lock e
//! l'apertura di configurazione, identità e journal. Ogni frame è un prefisso
//! di lunghezza unsigned a 32 bit big-endian seguito da un documento JSON UTF-8
//! del crate [`totum_contract`]: il prefisso è trasporto, non envelope.
//!
//! Regole:
//!
//! - solo `getStatus` della superficie A è servito, con la versione di lavoro
//!   del contratto e la correlazione con l'identificatore della richiesta;
//! - la lunghezza è validata prima di allocare il corpo: zero e valori oltre
//!   [`totum_contract::MAX_MESSAGE_BYTES`] sono rifiutati;
//! - entrambi gli estremi verificano l'UID del peer con le credenziali fornite
//!   dal sistema (`getpeereid` su macOS, `SO_PEERCRED` su Linux); un UID diverso
//!   o non leggibile chiude la connessione. Due processi dello stesso account
//!   restano indistinguibili: l'identità è dell'account, non dell'eseguibile;
//! - la scoperta del client è in sola lettura: nessuna directory, file o ACL
//!   viene creata, `state.lock` non viene aperto e nessun servizio parte;
//! - un endpoint residuo viene rimosso soltanto sotto il lock, se esiste
//!   l'evidenza persistita della sua creazione da parte di Totum, se l'identità
//!   della voce coincide con quella registrata, se tipo, proprietario e
//!   protezioni sono quelli attesi e se la connessione di prova dimostra che
//!   nessuno è in ascolto; un socket senza evidenza, con evidenza invalida o
//!   discordante, file, collegamenti e stati ambigui producono un rifiuto senza
//!   cancellazione;
//! - lo scambio è limitato nel tempo complessivo e le connessioni servite sono
//!   limitate; un client lento o malformato non arresta il daemon.
//!
//! Il modulo esiste su macOS e Linux: Windows mantiene il comportamento dei
//! binari precedente a D5.1.

mod client;
mod endpoint;
mod error;
mod frame;
mod server;

#[cfg(test)]
mod tests;

pub use client::{query_status, status_endpoint};
pub use error::AdminError;
pub use server::{Listener, Status};
pub use totum_contract::{IdentityState, StatusReport};

use std::time::Duration;

/// Nome del socket amministrativo nella radice di stato per account.
pub const SOCKET_FILE: &str = "admin.sock";

/// Nome dell'evidenza persistita della creazione del socket.
///
/// Formato `totum-admin-sock v1 <dispositivo> <inode>\n`, al massimo 128 byte;
/// esiste soltanto mentre esiste il socket che descrive.
pub const EVIDENCE_FILE: &str = "admin.sock.evidence";

/// Limite totale di uno scambio richiesta/risposta, dalla connessione alla
/// chiusura. Vale anche per un peer che invia i byte lentamente.
pub const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(5);

/// Numero massimo di connessioni servite contemporaneamente. Le connessioni in
/// eccesso vengono chiuse subito, senza coda applicativa illimitata.
pub const MAX_CONNECTIONS: usize = 8;
