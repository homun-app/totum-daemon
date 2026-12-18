//! Adapter di Totum per ZCode (superficie `app-server`).

#![deny(unsafe_code)]

mod action;
mod adapter;
mod args;
mod ids;
mod line;
mod root;

pub use adapter::{Exit, run};
