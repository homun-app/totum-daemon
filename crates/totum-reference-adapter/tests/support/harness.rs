//! Harness comune alle prove dell'adapter di riferimento: avvio dei figli e
//! lock della radice nello stesso processo di prova.
//!
//! Il modulo vive nel crate del daemon, che tutte le prove di processo del
//! workspace hanno sotto mano: `crates/totum-daemon/tests/support/harness.rs`.
//! Le prove lo includono da qui, con
//! `#[path = "support/harness.rs"] mod harness;`.
//!
//! Qui l'hub tiene il lock con il journal per tutta la sua vita e l'adapter
//! nasce dalla libreria, dentro `Hub::start_adapter` e dentro il giro del
//! supervisore: ogni prova apre il journal con [`open_journal`] e avvolge in
//! [`spawning`] le chiamate che possono avviare il processo dell'adapter.

#[path = "../../../totum-daemon/tests/support/harness.rs"]
mod shared;

pub use shared::*;
