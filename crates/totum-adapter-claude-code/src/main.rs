//! `totum-adapter-claude-code`: parla la superficie C su stdin/stdout.
//!
//! L'involucro è minimale: la logica vive nella libreria (`adapter::run`),
//! così da essere provabile senza avviare il processo. Al ritorno il socket
//! degli hook è già stato rimosso; un errore produce un messaggio redatto su
//! stderr e un codice di uscita diverso da zero.

#![deny(unsafe_code)]

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod imp {
    use std::io::{self, Write};
    use std::process;

    use totum_adapter_claude_code::adapter;

    pub(crate) fn main() {
        if let Err(exit) = adapter::run() {
            // Un errore di scrittura su stderr non deve cambiare l'esito.
            let _ = writeln!(
                io::stderr(),
                "totum-adapter-claude-code: {}",
                exit.message()
            );
            process::exit(exit.code());
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn main() {
    imp::main();
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn main() {
    eprintln!("Claude Code adapter: macOS and Linux only");
    std::process::exit(2);
}
