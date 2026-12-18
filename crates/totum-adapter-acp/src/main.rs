#![deny(unsafe_code)]

use std::io::{self, Write};
use std::process;

fn main() {
    if let Err(exit) = totum_adapter_acp::run() {
        let _ = writeln!(io::stderr(), "totum-adapter-acp: {}", exit.message);
        process::exit(exit.code);
    }
}
