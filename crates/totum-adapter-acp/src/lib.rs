//! Adapter di Totum per gli agenti che parlano l'Agent Client Protocol (ACP)
//! v1 su stdio. Il primo profilo è Gemini CLI (`gemini --acp`).
//!
//! Il processo parla la superficie C con l'hub e avvia l'agente come figlio,
//! con cui scambia JSON-RPC ACP una riga per messaggio. Il modulo [`acp`]
//! contiene i tipi del protocollo, scritti a mano; è pubblico soltanto
//! perché l'agente finto delle prove, che vive nello stesso pacchetto, lo
//! riusa.

#![deny(unsafe_code)]

mod action;
mod adapter;
mod args;
mod child;
mod ids;
mod line;
mod root;

pub mod acp;

pub use adapter::{Exit, run};
