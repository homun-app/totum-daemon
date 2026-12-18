//! Adapter di Totum per gli agenti che parlano l'Agent Client Protocol (ACP)
//! v1 su stdio. Il primo profilo è Gemini CLI (`gemini --acp`).
//!
//! Il processo parla la superficie C con l'hub e avvia l'agente come figlio,
//! con cui scambia JSON-RPC ACP una riga per messaggio. Il modulo [`acp`]
//! contiene i tipi del protocollo, scritti a mano; è pubblico soltanto
//! perché l'agente finto delle prove, che vive nello stesso pacchetto, lo
//! riusa.
//!
//! Con l'argomento facoltativo `--hook-socket` l'adapter osserva anche le
//! sessioni di Gemini CLI avviate a mano nel terminale, tramite gli hook
//! dell'estensione di Totum (AD-057): l'eseguibile `totum-gemini-hook`
//! inoltra sul socket locale uno stato minimo e l'adapter dichiara quelle
//! sessioni con la sola lettura dello stato. [`hook`] ne tiene la cornice e
//! la logica, [`extension`] compone la cartella da collegare a Gemini CLI.
//! Sono parti di macOS e Linux: `native` è l'unico modulo con codice
//! `unsafe`, il resto del crate lo vieta; sugli altri sistemi i moduli non
//! compaiono e il crate continua a compilare.

#![deny(unsafe_code)]

mod action;
mod adapter;
mod args;
mod child;
#[cfg(unix)]
pub mod extension;
#[cfg(unix)]
mod frames;
#[cfg(unix)]
pub mod hook;
#[cfg(unix)]
mod hook_socket;
mod ids;
mod line;
#[cfg(unix)]
mod native;
mod root;

pub mod acp;

pub use adapter::{Exit, run};
