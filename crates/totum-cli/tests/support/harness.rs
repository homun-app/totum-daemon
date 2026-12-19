//! Harness comune alle prove di processo della CLI: avvio dei figli e lock
//! della radice nello stesso processo di prova.
//!
//! Il modulo vive nel crate del daemon, che tutte le prove di processo del
//! workspace hanno sotto mano: `crates/totum-daemon/tests/support/harness.rs`.
//! Le prove lo includono da qui, con
//! `#[path = "support/harness.rs"] mod harness;`.

#[path = "../../../totum-daemon/tests/support/harness.rs"]
mod shared;

pub use shared::*;
