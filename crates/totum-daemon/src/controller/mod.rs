//! Endpoint locale del controller di prova `local-test` (M3.2, M3.3; AD-032,
//! AD-033), su macOS, Linux e Windows.
//!
//! È il primo canale reale della superficie B: il daemon residente serve
//! `streamOpen`, `commandSubmit` e `commandLookup` a nome di `local-test` — sul
//! socket `controller.sock` della radice di stato a macOS e Linux, sulla named
//! pipe `\\.\pipe\totum-controller-<SID>` a Windows — e la CLI — `totum watch`,
//! `totum decide` e `totum reply` — è il suo primo client, attraverso la
//! [parte client](client) di questo modulo.
//!
//! - **Condizionato al registro.** L'endpoint esiste soltanto se la voce
//!   `local-test` del registro è attiva con nome e grant fissi
//!   ([`crate::controller_registry::LocalTest::Enabled`]): lo legge una sola
//!   volta [`super::startup::open`], prima della prontezza, e la voce è già
//!   registrata nell'hub quando il thread dell'hub parte.
//! - **Stesse protezioni del canale amministrativo** (AD-015, AD-023, AD-024):
//!   su macOS e Linux socket nella radice 0700, modalità 0600 verificata,
//!   evidenza persistita `controller.sock.evidence`, recupero del solo residuo
//!   proprio sotto il lock e verifica dell'UID del peer dalle due parti; su
//!   Windows named pipe con DACL esplicita e protetta, prima istanza esclusiva,
//!   impersonazione del client sul server e verifica del processo server sul
//!   client. Cornice e limite di 64 KiB sono gli stessi. Le primitive sono
//!   quelle di [`crate::admin`], generalizzate sul nome dell'endpoint e, su
//!   Windows, sul limite delle istanze.
//! - **Proprietario unico dell'hub** (AD-029): i thread delle connessioni non
//!   toccano l'hub. Parlano con il thread dell'hub con un canale di richieste
//!   e ricevono le risposte su un canale in uscita per connessione, limitato a
//!   [`OUTBOUND_CAPACITY`] messaggi: se è pieno, l'hub chiude lo stream e la
//!   connessione invece di attendere.
//! - **Nessuna identità oltre l'account.** Ogni processo dello stesso account
//!   che apre l'endpoint parla come `local-test`: è accettabile soltanto perché
//!   la voce si abilita a mano con conferma e l'endpoint non esce dalla
//!   macchina.
//!
//! Il servizio di una connessione ([`connection`]) è lo stesso sui tre
//! sistemi; cambiano soltanto il listener — [`server`] sul socket,
//! [`windows`] sulla pipe — e il trasporto ([`transport`]). Le prove che
//! attraversano l'endpoint vero con un hub sono comuni ai tre sistemi
//! ([`harness`]).

pub(crate) mod client;
pub(crate) mod connection;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) mod endpoint;
mod error;
#[cfg(test)]
mod harness;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) mod server;
pub(crate) mod service;
pub(crate) mod transport;
#[cfg(windows)]
mod windows;
mod wire;

pub use client::{
    Client, Decision, LOOKUP_INTERVAL, OUTCOME_LIMIT, Projection, RECONNECT_INTERVAL,
    RECONNECT_LIMIT, REPLY_PATIENCE, SILENCE_LIMIT, check_decision, check_identifiers,
    command_exit, controller_endpoint, decision, document_line, encode_line, lookup_message,
    new_command_id, receipt_line, request_line, resync_line, session_line, snapshot_lines,
    submit_message,
};
pub use error::{ControllerError, Exit};
pub use totum_contract::message::{Body, ControllerMessage, Message};
pub use totum_contract::surface_b::{
    CommandLookupOutcome, CommandReceipt, CommandState, RequestKind, RequestState, RequestUpdate,
    ResyncReason, RiskClass, SessionView,
};

use std::time::Duration;

use crate::admin::{CONTROLLER_EVIDENCE_FILE, CONTROLLER_SOCKET_FILE, EXCHANGE_TIMEOUT};

/// Nome del socket del controller nella radice di stato.
///
/// Esiste su macOS e Linux; su Windows l'endpoint è una named pipe il cui nome
/// deriva dal SID dell'account.
pub const SOCKET_FILE: &str = CONTROLLER_SOCKET_FILE;

/// Nome dell'evidenza persistita della creazione del socket del controller.
///
/// Esiste su macOS e Linux; su Windows non esistono residui né evidenze.
pub const EVIDENCE_FILE: &str = CONTROLLER_EVIDENCE_FILE;

/// Connessioni servite contemporaneamente. Su macOS e Linux le eccedenti sono
/// chiuse subito in scrittura, senza risposta e senza leggere alcun frame; su
/// Windows è il numero di istanze della pipe, e un client che le trova tutte
/// connesse vede la pipe occupata.
pub const MAX_CONTROLLER_CONNECTIONS: usize = 4;

/// Messaggi che il canale in uscita di una connessione tiene prima che
/// l'hub consideri il client un consumatore lento e lo disconnetta.
pub const OUTBOUND_CAPACITY: usize = 256;

/// Richieste servite da un giro del thread dell'hub prima di tornare agli
/// adapter.
pub const REQUEST_BATCH: usize = 64;

/// Documenti che un giro consegna a ogni stream aperto.
pub const POLL_LIMIT: usize = 32;

/// Silenzio di uno stream dopo cui il client riceve un `heartbeat`.
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);

/// Tempo entro cui il thread che scrive deve consegnare un frame al client.
pub(crate) const WRITE_TIMEOUT: Duration = EXCHANGE_TIMEOUT;

/// Attesa dopo un errore di accettazione, così un errore persistente non
/// diventa un ciclo attivo.
#[cfg(any(target_os = "macos", target_os = "linux"))]
const ACCEPT_BACKOFF: Duration = Duration::from_secs(1);

/// Documento codificato, pronto per la rete: il corpo di un frame.
pub(crate) type Frame = Vec<u8>;

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use server::Listener;
#[cfg(windows)]
pub(crate) use windows::Listener;

pub(crate) use connection::HubHandle;
pub(crate) use service::{Request, Service};
