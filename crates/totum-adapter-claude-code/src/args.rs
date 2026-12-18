//! Argomenti dell'eseguibile dell'adapter.
//!
//! L'host degli adapter avvia il processo con l'ambiente vuoto e soli
//! argomenti strutturati: tutto arriva dagli argomenti, mai dall'ambiente
//! ereditato. Un argomento mancante, sconosciuto, ripetuto o non assoluto è un
//! errore di avvio (codice di uscita 2), segnalato prima di scrivere qualunque
//! cornice.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Nomi degli argomenti, nell'ordine in cui compaiono in [`Config`].
const FLAGS: [&str; 8] = [
    "--claude",
    "--observe-root",
    "--hook-socket",
    "--home",
    "--decision-timeout-ms",
    "--channel-socket",
    "--input-confirm-ms",
    "--held-permission-ms",
];

/// Scadenza della decisione di una richiesta, in millisecondi: intervallo
/// ammesso e valore predefinito (cinque minuti). Vale per le approvazioni di M5
/// e per le richieste di input di M6.1.
const DECISION_TIMEOUT_MIN_MS: u64 = 1_000;
const DECISION_TIMEOUT_MAX_MS: u64 = 300_000;
const DECISION_TIMEOUT_DEFAULT_MS: u64 = 300_000;

/// Finestra della conferma di una consegna sul canale (M6.1), in
/// millisecondi: intervallo ammesso e valore predefinito.
const INPUT_CONFIRM_MIN_MS: u64 = 100;
const INPUT_CONFIRM_MAX_MS: u64 = 60_000;
const INPUT_CONFIRM_DEFAULT_MS: u64 = 5_000;

/// Durata massima della trattenuta di una richiesta di approvazione in attesa
/// del collegamento della sua sessione (M7-C1), in millisecondi: intervallo
/// ammesso e valore predefinito. Il valore predefinito supera il giro
/// periodico della discovery dell'hub (30 s) e resta sotto il budget dell'hook
/// e sotto la scadenza della decisione.
const HELD_PERMISSION_MIN_MS: u64 = 1_000;
const HELD_PERMISSION_MAX_MS: u64 = 300_000;
const HELD_PERMISSION_DEFAULT_MS: u64 = 60_000;

/// Configurazione avviata dagli argomenti.
#[derive(Debug, Clone)]
pub(crate) struct Config {
    /// Percorso assoluto dell'eseguibile `claude`.
    pub(crate) claude: PathBuf,
    /// Directory assoluta osservata (garanzia 1).
    pub(crate) observe_root: PathBuf,
    /// Percorso assoluto del socket su cui ascoltare i segnali degli hook.
    pub(crate) hook_socket: PathBuf,
    /// Valore di `HOME` passato ai processi `claude` figli, se dato.
    pub(crate) home: Option<OsString>,
    /// Quanto a lungo l'adapter tiene aperta una richiesta di approvazione in
    /// attesa di una decisione dell'hub.
    pub(crate) decision_timeout: Duration,
    /// Percorso assoluto del socket dei server di canale (M6.1), se dato:
    /// assente, le richieste di input non sono offerte.
    pub(crate) channel_socket: Option<PathBuf>,
    /// Quanto a lungo una consegna sul canale attende l'effetto osservabile
    /// dell'esecuzione (M6.1).
    pub(crate) input_confirm: Duration,
    /// Quanto a lungo l'adapter trattiene una richiesta di approvazione di
    /// un'esecuzione non ancora collegata (M7-C1).
    pub(crate) held_permission: Duration,
}

/// Errore di avvio: il messaggio è redatto e va su stderr.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ArgumentError(pub(crate) String);

/// Legge gli argomenti del processo (nome del programma compreso).
pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Config, ArgumentError> {
    let mut args = args.into_iter();
    // Il primo argomento è il nome del programma.
    let _ = args.next();
    let mut values: Vec<Option<OsString>> = vec![None; FLAGS.len()];
    while let Some(argument) = args.next() {
        let name = argument
            .to_str()
            .ok_or_else(|| ArgumentError("argomento non di tipo testuale".to_owned()))?;
        let index = FLAGS
            .iter()
            .position(|flag| *flag == name)
            .ok_or_else(|| ArgumentError(format!("argomento sconosciuto `{name}`")))?;
        if values[index].is_some() {
            return Err(ArgumentError(format!("argomento ripetuto `{name}`")));
        }
        values[index] = Some(
            args.next()
                .ok_or_else(|| ArgumentError(format!("manca il valore di `{name}`")))?,
        );
    }
    let mut values = values.into_iter();
    let claude = absolute_path(values.next(), "--claude")?;
    let observe_root = absolute_path(values.next(), "--observe-root")?;
    let hook_socket = absolute_path(values.next(), "--hook-socket")?;
    let home = match values.next().flatten() {
        Some(value) if Path::new(&value).is_absolute() => Some(value),
        // `--home` è facoltativo: un valore assente è lecito, uno relativo no.
        Some(_) => {
            return Err(ArgumentError(
                "l'argomento `--home` richiede un percorso assoluto".to_owned(),
            ));
        }
        None => None,
    };
    // `--decision-timeout-ms` è facoltativo; un valore fuori intervallo o non
    // numerico è un errore di avvio, come gli altri argomenti.
    let decision_timeout = match values.next().flatten() {
        Some(value) => decision_timeout(&value)?,
        None => Duration::from_millis(DECISION_TIMEOUT_DEFAULT_MS),
    };
    // `--channel-socket` è facoltativo (M6.1): assente, l'adapter non ascolta
    // alcun canale; presente, richiede un percorso assoluto.
    let channel_socket = match values.next().flatten() {
        Some(value) if Path::new(&value).is_absolute() => Some(PathBuf::from(value)),
        Some(_) => {
            return Err(ArgumentError(
                "l'argomento `--channel-socket` richiede un percorso assoluto".to_owned(),
            ));
        }
        None => None,
    };
    let input_confirm = match values.next().flatten() {
        Some(value) => input_confirm(&value)?,
        None => Duration::from_millis(INPUT_CONFIRM_DEFAULT_MS),
    };
    // `--held-permission-ms` è facoltativo (M7-C1): assente, vale il valore
    // predefinito.
    let held_permission = match values.next().flatten() {
        Some(value) => held_permission(&value)?,
        None => Duration::from_millis(HELD_PERMISSION_DEFAULT_MS),
    };
    Ok(Config {
        claude,
        observe_root,
        hook_socket,
        home,
        decision_timeout,
        channel_socket,
        input_confirm,
        held_permission,
    })
}

/// Estrae un percorso obbligatorio e assoluto.
fn absolute_path(value: Option<Option<OsString>>, flag: &str) -> Result<PathBuf, ArgumentError> {
    match value.flatten() {
        Some(value) if Path::new(&value).is_absolute() => Ok(PathBuf::from(value)),
        Some(_) => Err(ArgumentError(format!(
            "l'argomento `{flag}` richiede un percorso assoluto"
        ))),
        None => Err(ArgumentError(format!(
            "manca l'argomento obbligatorio `{flag}`"
        ))),
    }
}

/// Scadenza della decisione dall'argomento: soltanto cifre, e un valore fra
/// 1000 e 300000 millisecondi.
fn decision_timeout(value: &OsStr) -> Result<Duration, ArgumentError> {
    milliseconds(
        value,
        "--decision-timeout-ms",
        DECISION_TIMEOUT_MIN_MS,
        DECISION_TIMEOUT_MAX_MS,
    )
}

/// Finestra della conferma dall'argomento: soltanto cifre, e un valore fra
/// 100 e 60000 millisecondi.
fn input_confirm(value: &OsStr) -> Result<Duration, ArgumentError> {
    milliseconds(
        value,
        "--input-confirm-ms",
        INPUT_CONFIRM_MIN_MS,
        INPUT_CONFIRM_MAX_MS,
    )
}

/// Durata della trattenuta dall'argomento (M7-C1): soltanto cifre, e un valore
/// fra 1000 e 300000 millisecondi.
fn held_permission(value: &OsStr) -> Result<Duration, ArgumentError> {
    milliseconds(
        value,
        "--held-permission-ms",
        HELD_PERMISSION_MIN_MS,
        HELD_PERMISSION_MAX_MS,
    )
}

/// Millisecondi da un argomento: soltanto cifre ASCII, e un valore
/// nell'intervallo chiuso ammesso.
fn milliseconds(value: &OsStr, flag: &str, min: u64, max: u64) -> Result<Duration, ArgumentError> {
    let parsed = value
        .to_str()
        .filter(|text| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|text| text.parse::<u64>().ok())
        .filter(|milliseconds| (min..=max).contains(milliseconds));
    parsed.map(Duration::from_millis).ok_or_else(|| {
        ArgumentError(format!(
            "l'argomento `{flag}` richiede un intero tra {min} e {max}"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    fn full() -> Vec<OsString> {
        os(&[
            "adapter",
            "--claude",
            "/bin/claude",
            "--observe-root",
            "/t/root",
            "--hook-socket",
            "/t/s/h.sock",
        ])
    }

    fn with_timeout(value: &str) -> Result<Config, ArgumentError> {
        let mut args = full();
        args.extend(os(&["--decision-timeout-ms", value]));
        parse(args)
    }

    #[test]
    fn accepts_the_three_required_arguments() {
        let config = parse(full()).expect("configurazione valida");
        assert_eq!(config.claude, PathBuf::from("/bin/claude"));
        assert_eq!(config.observe_root, PathBuf::from("/t/root"));
        assert_eq!(config.hook_socket, PathBuf::from("/t/s/h.sock"));
        assert!(config.home.is_none());
        assert_eq!(config.decision_timeout, Duration::from_secs(300));
        // Senza `--channel-socket` il canale non è offerto, e la finestra di
        // conferma ha il valore predefinito (M6.1).
        assert!(config.channel_socket.is_none());
        assert_eq!(config.input_confirm, Duration::from_secs(5));
        // Senza `--held-permission-ms` la trattenuta ha il valore predefinito
        // (M7-C1).
        assert_eq!(config.held_permission, Duration::from_secs(60));
    }

    #[test]
    fn accepts_an_absolute_channel_socket() {
        let mut args = full();
        args.extend(os(&["--channel-socket", "/t/c/c.sock"]));
        let config = parse(args).expect("configurazione valida");
        assert_eq!(config.channel_socket, Some(PathBuf::from("/t/c/c.sock")));
        // Un percorso relativo è un errore di avvio, come gli altri.
        let mut args = full();
        args.extend(os(&["--channel-socket", "c.sock"]));
        let error = parse(args).expect_err("canale relativo");
        assert!(error.0.contains("--channel-socket"), "{error:?}");
    }

    #[test]
    fn the_input_confirmation_window_is_an_integer_within_its_interval() {
        for value in ["100", "5000", "60000"] {
            let mut args = full();
            args.extend(os(&["--input-confirm-ms", value]));
            assert_eq!(
                parse(args).expect("intervallo ammesso").input_confirm,
                Duration::from_millis(value.parse::<u64>().expect("numero")),
                "{value}"
            );
        }
        for value in ["99", "60001", "abc", "", "-5", "+100", "100.0"] {
            let mut args = full();
            args.extend(os(&["--input-confirm-ms", value]));
            let error = parse(args).expect_err("fuori intervallo o non numerico");
            assert!(error.0.contains("--input-confirm-ms"), "{value}: {error:?}");
        }
    }

    #[test]
    fn the_held_permission_is_an_integer_within_its_interval() {
        for value in ["1000", "60000", "300000"] {
            let mut args = full();
            args.extend(os(&["--held-permission-ms", value]));
            assert_eq!(
                parse(args).expect("intervallo ammesso").held_permission,
                Duration::from_millis(value.parse::<u64>().expect("numero")),
                "{value}"
            );
        }
        for value in ["999", "300001", "abc", "", "-5", "+60000", "60000.0"] {
            let mut args = full();
            args.extend(os(&["--held-permission-ms", value]));
            let error = parse(args).expect_err("fuori intervallo o non numerico");
            assert!(
                error.0.contains("--held-permission-ms"),
                "{value}: {error:?}"
            );
        }
    }

    #[test]
    fn accepts_an_absolute_home() {
        let mut args = full();
        args.extend(os(&["--home", "/t/home"]));
        let config = parse(args).expect("configurazione valida");
        assert_eq!(config.home, Some(OsString::from("/t/home")));
    }

    #[test]
    fn the_decision_timeout_is_an_integer_within_its_interval() {
        for value in ["1000", "1500", "300000"] {
            assert_eq!(
                with_timeout(value)
                    .expect("intervallo ammesso")
                    .decision_timeout,
                Duration::from_millis(value.parse::<u64>().expect("numero")),
                "{value}"
            );
        }
        for value in [
            "999", "300001",
            // Non numerico, o numerico in una forma che non è un intero di cifre.
            "abc", "", "-5", "+1000", " 1000", "1000 ", "1000.0", "1_000", "0x3e8", "١٠٠٠",
        ] {
            let error = with_timeout(value).expect_err("fuori intervallo o non numerico");
            assert!(
                error.0.contains("--decision-timeout-ms"),
                "{value}: {error:?}"
            );
        }
        // Il valore manca del tutto.
        let mut dangling = full();
        dangling.push("--decision-timeout-ms".into());
        assert!(parse(dangling).is_err(), "argomento senza valore");
        // Ripetuto, come ogni altro argomento.
        let mut repeated = full();
        repeated.extend(os(&[
            "--decision-timeout-ms",
            "1000",
            "--decision-timeout-ms",
            "2000",
        ]));
        assert!(parse(repeated).is_err(), "argomento ripetuto");
    }

    #[test]
    fn rejects_missing_relative_unknown_and_repeated_arguments() {
        for skip in [1usize, 3, 5] {
            let mut args = full();
            args.drain(skip..skip + 2);
            assert!(
                parse(args).is_err(),
                "manca l'argomento in posizione {skip}"
            );
        }
        for index in [2usize, 4, 6] {
            let mut args = full();
            args[index] = "relative/path".into();
            assert!(
                parse(args).is_err(),
                "percorso relativo in posizione {index}"
            );
        }
        let mut unknown = full();
        unknown.extend(os(&["--bogus", "x"]));
        assert!(parse(unknown).is_err(), "argomento sconosciuto");
        let mut repeated = full();
        repeated.extend(os(&["--claude", "/bin/other"]));
        assert!(parse(repeated).is_err(), "argomento ripetuto");
        let mut dangling = full();
        dangling.push("--home".into());
        assert!(parse(dangling).is_err(), "argomento senza valore");
        let mut relative_home = full();
        relative_home.extend(os(&["--home", "home"]));
        assert!(parse(relative_home).is_err(), "home relativa");
        let mut positional = full();
        positional.push("/unexpected".into());
        assert!(parse(positional).is_err(), "argomento posizionale");
    }

    #[test]
    fn every_required_flag_has_a_distinct_name() {
        let mut names = FLAGS.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), FLAGS.len());
    }
}
