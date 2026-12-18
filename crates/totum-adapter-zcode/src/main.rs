#![deny(unsafe_code)]

use std::io::{self, Write};
use std::process;

fn main() {
    if let Err(exit) = totum_adapter_zcode::run() {
        let _ = writeln!(io::stderr(), "totum-adapter-zcode: {}", exit.message);
        process::exit(exit.code);
    }
}
