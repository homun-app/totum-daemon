//! Client di prova per il collaudo fra due host (D13).
//!
//! Esempio eseguibile separato dal daemon di produzione:
//! - `init --dir <directory>` genera quattro identita P-256 e stampa solo le
//!   chiavi pubbliche compresse;
//! - `registry --keys <directory>` stampa un registro schema 3 completo per
//!   la provvisione dell'host A;
//! - `run --host <host> --port <port> --keys <directory> (--cert <hub.crt> |
//!   --pin <64-hex>) [--daemon-log <file>]` esegue la matrice TB/N20.
//!
//! La guida completa e in `docs/controller-channel.md`. Le chiavi private non
//! vengono mai stampate e la credenziale del relay non entra nell'esito.

#[path = "../tests/support/channel_probe.rs"]
mod probe;

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

const USAGE: &str = "uso:
  channel_probe init --dir <directory>
  channel_probe registry --keys <directory>
  channel_probe run --host <host> --port <port> --keys <directory> (--cert <hub.crt> | --pin <64-hex>) [--daemon-log <file>]
";

enum CliError {
    Usage(String),
    Failure(String),
}

fn main() {
    let code = match run() {
        Ok(code) => code,
        Err(CliError::Usage(message)) => {
            eprintln!("errore di uso: {message}\n\n{USAGE}");
            2
        }
        Err(CliError::Failure(message)) => {
            eprintln!("errore: {message}");
            1
        }
    };
    std::process::exit(code);
}

fn run() -> Result<i32, CliError> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--help" | "-h" | "help") => {
            print!("{USAGE}");
            Ok(0)
        }
        Some("init") => run_init(&args[1..]),
        Some("registry") => run_registry(&args[1..]),
        Some("run") => run_probe(&args[1..]),
        Some(other) => Err(CliError::Usage(format!("comando sconosciuto: {other}"))),
        None => Err(CliError::Usage("comando mancante".to_owned())),
    }
}

fn parse_flags(args: &[String]) -> Result<BTreeMap<String, String>, CliError> {
    let mut flags = BTreeMap::new();
    let mut index = 0;
    while index < args.len() {
        let flag = &args[index];
        if !flag.starts_with("--") {
            return Err(CliError::Usage(format!("opzione inattesa: {flag}")));
        }
        let value = args
            .get(index + 1)
            .ok_or_else(|| CliError::Usage(format!("valore mancante per {flag}")))?;
        if value.starts_with("--") {
            return Err(CliError::Usage(format!("valore mancante per {flag}")));
        }
        if flags.insert(flag.clone(), value.clone()).is_some() {
            return Err(CliError::Usage(format!("opzione ripetuta: {flag}")));
        }
        index += 2;
    }
    Ok(flags)
}

fn only_flags(flags: &BTreeMap<String, String>, allowed: &[&str]) -> Result<(), CliError> {
    for flag in flags.keys() {
        if !allowed.contains(&flag.as_str()) {
            return Err(CliError::Usage(format!("opzione non ammessa: {flag}")));
        }
    }
    Ok(())
}

fn required<'a>(flags: &'a BTreeMap<String, String>, flag: &str) -> Result<&'a str, CliError> {
    flags
        .get(flag)
        .map(String::as_str)
        .ok_or_else(|| CliError::Usage(format!("opzione mancante: {flag}")))
}

fn run_init(args: &[String]) -> Result<i32, CliError> {
    let flags = parse_flags(args)?;
    only_flags(&flags, &["--dir"])?;
    let dir = PathBuf::from(required(&flags, "--dir")?);
    let identities = probe::generate_identities().map_err(CliError::Failure)?;
    probe::save_identities(&dir, &identities).map_err(CliError::Failure)?;
    println!("identita generate in {}", dir.display());
    println!("alice    spki: {}", identities.alice.spki_hex());
    println!("bob      spki: {}", identities.bob.spki_hex());
    println!("revoked  spki: {}", identities.revoked.spki_hex());
    println!(
        "stranger spki (non registrare): {}",
        identities.stranger.spki_hex()
    );
    Ok(0)
}

fn run_registry(args: &[String]) -> Result<i32, CliError> {
    let flags = parse_flags(args)?;
    only_flags(&flags, &["--keys"])?;
    let keys = PathBuf::from(required(&flags, "--keys")?);
    let identities = probe::load_identities(&keys).map_err(CliError::Failure)?;
    let document = probe::registry_document(&identities, probe::RegistryMode::Full)
        .map_err(CliError::Failure)?;
    print!("{document}");
    Ok(0)
}

fn run_probe(args: &[String]) -> Result<i32, CliError> {
    let flags = parse_flags(args)?;
    only_flags(
        &flags,
        &[
            "--host",
            "--port",
            "--keys",
            "--cert",
            "--pin",
            "--daemon-log",
        ],
    )?;
    let host = required(&flags, "--host")?.to_owned();
    let port = required(&flags, "--port")?
        .parse::<u16>()
        .map_err(|_| CliError::Usage("porta non valida".to_owned()))?;
    if port == 0 {
        return Err(CliError::Usage("porta non valida".to_owned()));
    }
    let keys = PathBuf::from(required(&flags, "--keys")?);
    let identities = probe::load_identities(&keys).map_err(CliError::Failure)?;
    let cert = flags.get("--cert").map(PathBuf::from);
    let pin_text = flags.get("--pin");
    let pin = match (cert, pin_text) {
        (Some(cert_path), Some(text)) => {
            let bytes = fs::read(&cert_path).map_err(|error| {
                CliError::Failure(format!(
                    "certificato non leggibile ({}): {error}",
                    cert_path.display()
                ))
            })?;
            let computed = probe::pin_from_certificate(&bytes);
            let expected = probe::parse_hex_32(text).map_err(CliError::Failure)?;
            if computed != expected {
                return Err(CliError::Failure(format!(
                    "pin diverso dallo SHA-256 del certificato {}",
                    cert_path.display()
                )));
            }
            computed
        }
        (Some(cert_path), None) => {
            let bytes = fs::read(&cert_path).map_err(|error| {
                CliError::Failure(format!(
                    "certificato non leggibile ({}): {error}",
                    cert_path.display()
                ))
            })?;
            let computed = probe::pin_from_certificate(&bytes);
            println!(
                "pin SHA-256 del certificato: {}",
                probe::hex_string(&computed)
            );
            computed
        }
        (None, Some(text)) => probe::parse_hex_32(text).map_err(CliError::Failure)?,
        (None, None) => {
            return Err(CliError::Usage("serve --cert oppure --pin".to_owned()));
        }
    };
    let mut config = probe::Config::new(host, port, pin, identities);
    config.daemon_log = flags.get("--daemon-log").map(PathBuf::from);
    let mut hook = || -> Result<(), String> {
        print!(
            "TB-24: ridurre i grant del controller alice su host A, poi premere INVIO su host B: "
        );
        io::stdout()
            .flush()
            .map_err(|error| format!("flush dello standard output: {error}"))?;
        let mut line = String::new();
        let read = io::stdin()
            .read_line(&mut line)
            .map_err(|error| format!("lettura dello standard input: {error}"))?;
        if read == 0 {
            return Err("standard input chiuso prima della riduzione dei grant".to_owned());
        }
        Ok(())
    };
    let mut stdout = io::stdout();
    let report = probe::execute(&config, &mut stdout, &mut hook).map_err(CliError::Failure)?;
    if report.success() { Ok(0) } else { Ok(1) }
}
