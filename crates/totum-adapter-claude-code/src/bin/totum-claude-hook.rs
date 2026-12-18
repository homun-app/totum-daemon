//! `totum-claude-hook`: invocato dagli hook del plugin, inoltra all'adapter un
//! segnale minimo e, per `PermissionRequest`, restituisce a Claude Code la
//! decisione di Totum.
//!
//! L'involucro garantisce la regola che vale in ogni caso: codice di uscita 0
//! e nessuna scrittura su stderr, anche davanti a un panico della logica
//! (`hook::run`). Il corpo del panico non viene mai stampato. Su stdout passa
//! soltanto ciò che `hook::run` scrive dopo una decisione ricevuta e valida:
//! un panico non può produrre un `allow`.

#![deny(unsafe_code)]

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod imp {
    use std::process;

    pub(crate) fn main() {
        std::panic::set_hook(Box::new(|_| {}));
        let _ = std::panic::catch_unwind(totum_adapter_claude_code::hook::run);
        process::exit(0);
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
