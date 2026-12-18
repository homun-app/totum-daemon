//! `totum-gemini-hook`: invocato dagli hook dell'estensione di Gemini CLI,
//! inoltra all'adapter lo stato minimo di una sessione del terminale.
//!
//! L'involucro garantisce la regola che vale in ogni caso, anche su un
//! sistema senza il socket degli hook e persino davanti a un panico della
//! logica (`hook::run`): codice di uscita 0, nessuna scrittura su stderr e su
//! stdout la sola riga `{}`. Gemini CLI legge `{}` come «nessuna decisione»
//! e prosegue; un panico non può decidere nulla, perché il suo corpo non
//! viene mai stampato.

#![deny(unsafe_code)]

#[cfg(unix)]
fn main() {
    std::panic::set_hook(Box::new(|_| {}));
    let _ = std::panic::catch_unwind(totum_adapter_acp::hook::run);
    exit_with_nothing_to_say();
}

/// Sistemi senza il socket degli hook: l'hook non può fare nulla e non deve
/// fermare Gemini CLI.
#[cfg(not(unix))]
fn main() {
    exit_with_nothing_to_say();
}

fn exit_with_nothing_to_say() -> ! {
    use std::io::Write;
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(b"{}\n");
    let _ = stdout.flush();
    std::process::exit(0);
}
