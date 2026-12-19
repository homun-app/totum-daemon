// Prevents additional console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// DA7f: `--uninstall` si legge prima di avviare Tauri — nessuna finestra,
// nessuna istanza singola, nessuna icona nella barra — e gira anche mentre
// l'applicazione è aperta; qualunque altra riga di comando è uso scorretto.
// Senza argomenti l'applicazione parte.
fn main() {
    if let Some(code) = totum_desktop::uninstall::command_line(std::env::args_os().skip(1)) {
        std::process::exit(i32::from(code));
    }
    totum_desktop::run()
}
