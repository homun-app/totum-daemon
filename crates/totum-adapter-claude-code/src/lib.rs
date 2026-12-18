//! Adapter di Totum per Claude Code, incrementi M4 (osservazione),
//! M5 (decisioni di approvazione), M5.1 (avviso di discovery), M6.1
//! (risposta tramite canale), M6.2 (risposta a una sessione background
//! tramite PTY) e M7-C1 (richiesta di approvazione trattenuta fino al
//! collegamento).
//!
//! Specifiche: `docs/plans/mvp-m4-claude-code-observe.md`,
//! `docs/plans/mvp-m5-claude-code-decisions.md`,
//! `docs/plans/mvp-m5-1-claude-code-hint.md`,
//! `docs/plans/mvp-m6-1-claude-code-channel.md`,
//! `docs/plans/mvp-m6-2-claude-code-background-pty.md` e
//! `docs/plans/mvp-m7-c1-permission-held.md`.
//!
//! La libreria contiene tutta la logica e gli eseguibili sono involucri
//! sottili:
//!
//! - [`adapter`] è il processo che parla la superficie C su stdin/stdout;
//! - [`hook`] è l'eseguibile invocato dagli hook del plugin: per gli eventi
//!   asincroni inoltra un segnale, per `PermissionRequest` inoltra la
//!   richiesta e restituisce la decisione;
//! - [`live_test`] è l'attrezzatura delle prove dal vivo.
//!
//! Il resto dei moduli è interno: argomenti, filtro della radice, identità,
//! normalizzazione degli stati, cornici del socket degli hook, stato delle
//! sessioni, processi figli con scadenza, discovery; per le decisioni
//! (M5): l'azione richiesta (descrizione e impronta), le cornici della
//! decisione, le richieste aperte; per il canale (M6.1): il socket delle
//! connessioni lunghe e le richieste di input; per la richiesta trattenuta
//! (M7-C1): le richieste in attesa del collegamento.
//!
//! `native` e `pty` (M6.2) sono i moduli con codice `unsafe`: il primo per la
//! verifica dell'account sul socket degli hook e il PID del processo padre
//! dell'hook, il secondo per `forkpty` e `execve` del sender del resume, con
//! il figlio limitato a chiamate asincrone. Il resto del crate lo vieta.

#![cfg(any(target_os = "macos", target_os = "linux"))]
#![deny(unsafe_code)]

pub mod adapter;
pub mod hook;
pub mod live_test;

pub(crate) mod action;
pub(crate) mod args;
pub(crate) mod channel_socket;
pub(crate) mod child;
pub(crate) mod decision;
pub(crate) mod discovery;
pub(crate) mod frames;
pub(crate) mod held;
pub(crate) mod hook_socket;
pub(crate) mod ids;
pub(crate) mod input_requests;
pub(crate) mod native;
pub(crate) mod pty;
pub(crate) mod requests;
pub(crate) mod resume;
pub(crate) mod root;
pub(crate) mod sessions;
pub(crate) mod signal;
pub(crate) mod state;
