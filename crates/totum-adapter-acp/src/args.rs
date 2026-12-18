use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use crate::adapter::Exit;

pub const DEFAULT_DECISION_TIMEOUT_MS: u64 = 300_000;
const MIN_DECISION_TIMEOUT_MS: u64 = 1_000;
const MAX_DECISION_TIMEOUT_MS: u64 = 300_000;

/// Identificativo tecnico della superficie: uno per tutti i profili.
pub const SURFACE: &str = "acp";

/// Un agente che parla ACP, con gli argomenti che lo portano in modalità ACP.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    pub name: &'static str,
    /// `ProductId` del prodotto.
    pub product: &'static str,
    /// Argomenti che il profilo aggiunge dopo quelli dati con `--agent-arg`.
    pub agent_args: &'static [&'static str],
}

impl Profile {
    /// Gemini CLI (`gemini --acp`).
    pub const GEMINI: Self = Self {
        name: "gemini",
        product: "gemini-cli",
        agent_args: &["--acp"],
    };

    /// Tabella chiusa dei profili.
    const ALL: &'static [Self] = &[Self::GEMINI];

    pub fn lookup(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|profile| profile.name == name)
    }

    /// Nomi dei profili, per il messaggio d'uso scorretto.
    pub fn names() -> Vec<&'static str> {
        Self::ALL.iter().map(|profile| profile.name).collect()
    }

    /// Identificativo dell'istanza runtime: `<prodotto>.acp`.
    pub fn runtime_id(&self) -> String {
        format!("{}.acp", self.product)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub profile: Profile,
    /// Eseguibile dell'agente: per Gemini CLI `node` oppure il binario `gemini`.
    pub agent: PathBuf,
    /// Argomenti dell'agente prima di quelli del profilo: per Gemini CLI con
    /// `node`, il percorso di `gemini.js`.
    pub agent_args: Vec<String>,
    pub observe_root: PathBuf,
    /// `HOME` del figlio, dove l'agente ha già salvato le proprie credenziali.
    pub home: Option<PathBuf>,
    /// `PATH` del figlio.
    pub path: Option<OsString>,
    /// Socket locale su cui l'eseguibile `totum-gemini-hook` inoltra lo stato
    /// delle sessioni di Gemini CLI avviate nel terminale (AD-057); `None`
    /// senza osservazione.
    pub hook_socket: Option<PathBuf>,
    pub decision_timeout: Duration,
}

impl Config {
    pub fn parse<I, S>(args: I) -> Result<Self, Exit>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut profile = None;
        let mut agent = None;
        let mut agent_args = Vec::new();
        let mut observe_root = None;
        let mut home = None;
        let mut path = None;
        let mut hook_socket = None;
        let mut decision_timeout_ms = DEFAULT_DECISION_TIMEOUT_MS;

        let mut iter = args.into_iter().map(Into::into);
        while let Some(flag) = iter.next() {
            let mut value = || -> Result<String, Exit> {
                iter.next()
                    .ok_or_else(|| Exit::usage(format!("missing value for {flag}")))
            };
            match flag.as_str() {
                "--profile" => {
                    let name = value()?;
                    profile = Some(Profile::lookup(&name).ok_or_else(|| {
                        Exit::usage(format!(
                            "unknown --profile: {name} (expected one of {})",
                            Profile::names().join(", ")
                        ))
                    })?);
                }
                "--agent" => agent = Some(absolute_path("--agent", &value()?)?),
                "--agent-arg" => {
                    let value = value()?;
                    if value.is_empty() {
                        return Err(Exit::usage("--agent-arg must not be empty"));
                    }
                    agent_args.push(value);
                }
                "--observe-root" => {
                    observe_root = Some(absolute_path("--observe-root", &value()?)?)
                }
                "--home" => home = Some(absolute_path("--home", &value()?)?),
                "--path" => {
                    let value = value()?;
                    if value.is_empty() {
                        return Err(Exit::usage("--path must not be empty"));
                    }
                    path = Some(OsString::from(value));
                }
                "--hook-socket" => hook_socket = Some(absolute_path("--hook-socket", &value()?)?),
                "--decision-timeout-ms" => {
                    let raw = value()?;
                    let parsed = raw.parse::<u64>().map_err(|_| {
                        Exit::usage(format!("invalid --decision-timeout-ms: {raw}"))
                    })?;
                    if !(MIN_DECISION_TIMEOUT_MS..=MAX_DECISION_TIMEOUT_MS).contains(&parsed) {
                        return Err(Exit::usage(format!(
                            "--decision-timeout-ms must be between {MIN_DECISION_TIMEOUT_MS} and {MAX_DECISION_TIMEOUT_MS}"
                        )));
                    }
                    decision_timeout_ms = parsed;
                }
                other => return Err(Exit::usage(format!("unknown argument: {other}"))),
            }
        }

        let require = |name: &str, value: Option<PathBuf>| {
            value.ok_or_else(|| Exit::usage(format!("missing required argument {name}")))
        };

        Ok(Self {
            profile: profile.ok_or_else(|| Exit::usage("missing required argument --profile"))?,
            agent: require("--agent", agent)?,
            agent_args,
            observe_root: require("--observe-root", observe_root)?,
            home,
            path,
            hook_socket,
            decision_timeout: Duration::from_millis(decision_timeout_ms),
        })
    }
}

fn absolute_path(flag: &str, value: &str) -> Result<PathBuf, Exit> {
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        return Err(Exit::usage(format!("{flag} must be an absolute path")));
    }
    if path.as_os_str().is_empty() {
        return Err(Exit::usage(format!("{flag} must not be empty")));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Vec<String> {
        vec![
            "--profile".into(),
            "gemini".into(),
            "--agent".into(),
            "/usr/local/bin/gemini".into(),
            "--observe-root".into(),
            "/tmp/work".into(),
        ]
    }

    #[test]
    fn parses_required_and_defaults() {
        let config = Config::parse(base()).unwrap();
        assert_eq!(config.profile, Profile::GEMINI);
        assert_eq!(config.profile.product, "gemini-cli");
        assert_eq!(config.profile.runtime_id(), "gemini-cli.acp");
        assert!(config.agent_args.is_empty());
        assert_eq!(config.observe_root, PathBuf::from("/tmp/work"));
        assert_eq!(config.decision_timeout, Duration::from_millis(300_000));
        assert!(config.home.is_none() && config.path.is_none());
    }

    #[test]
    fn repeated_agent_args_keep_their_order() {
        let mut args = base();
        args.extend(
            [
                "--agent-arg",
                "/opt/gemini/gemini.js",
                "--agent-arg",
                "--debug",
                "--path",
                "/usr/local/bin:/usr/bin",
                "--home",
                "/Users/someone",
                "--decision-timeout-ms",
                "60000",
            ]
            .map(String::from),
        );
        let config = Config::parse(args).unwrap();
        assert_eq!(
            config.agent_args,
            vec!["/opt/gemini/gemini.js".to_string(), "--debug".to_string()]
        );
        assert_eq!(
            config.path.as_deref(),
            Some("/usr/local/bin:/usr/bin".as_ref())
        );
        assert_eq!(config.home, Some(PathBuf::from("/Users/someone")));
        assert_eq!(config.decision_timeout, Duration::from_secs(60));
        // Il profilo aggiunge i suoi argomenti dopo quelli dell'utente.
        assert_eq!(config.profile.agent_args, &["--acp"]);
        assert!(config.hook_socket.is_none());
    }

    #[test]
    fn the_hook_socket_is_optional_and_absolute() {
        let mut args = base();
        args.extend(["--hook-socket".into(), "/t/hooks/gemini.sock".into()]);
        let config = Config::parse(args).unwrap();
        assert_eq!(
            config.hook_socket,
            Some(PathBuf::from("/t/hooks/gemini.sock"))
        );

        let mut args = base();
        args.extend(["--hook-socket".into(), "relative.sock".into()]);
        assert_eq!(
            Config::parse(args).unwrap_err().message,
            "--hook-socket must be an absolute path"
        );
        let mut args = base();
        args.push("--hook-socket".into());
        assert_eq!(
            Config::parse(args).unwrap_err().message,
            "missing value for --hook-socket"
        );
    }

    #[test]
    fn rejects_missing_unknown_relative_and_out_of_range() {
        let usage = |args: Vec<String>| Config::parse(args).unwrap_err().code;

        assert_eq!(usage(vec![]), 2);
        // Mancano `--agent` e `--observe-root`.
        assert_eq!(usage(vec!["--profile".into(), "gemini".into()]), 2);
        // Profilo fuori dalla tabella chiusa.
        let mut args = base();
        args[1] = "qoder".into();
        assert_eq!(usage(args.clone()), 2);
        assert_eq!(
            Config::parse(args).unwrap_err().message,
            "unknown --profile: qoder (expected one of gemini)"
        );

        let mut args = base();
        args.extend(["--home".into(), "relative".into()]);
        assert_eq!(usage(args), 2);

        let mut args = base();
        args.push("--bogus".into());
        assert_eq!(usage(args), 2);

        let mut args = base();
        args.push("--agent".into());
        assert_eq!(usage(args), 2, "valore mancante");

        let mut args = base();
        args.extend(["--path".into(), "".into()]);
        assert_eq!(usage(args), 2);

        let mut args = base();
        args.extend(["--agent-arg".into(), "".into()]);
        assert_eq!(usage(args), 2);
    }

    #[test]
    fn decision_timeout_stays_between_one_second_and_five_minutes() {
        let with_timeout = |raw: &str| {
            let mut args = base();
            args.extend(["--decision-timeout-ms".into(), raw.into()]);
            args
        };
        for raw in ["999", "300001", "abc", "-1"] {
            assert_eq!(
                Config::parse(with_timeout(raw)).unwrap_err().code,
                2,
                "{raw}"
            );
        }
        for (raw, millis) in [("1000", 1_000u64), ("300000", 300_000)] {
            assert_eq!(
                Config::parse(with_timeout(raw)).unwrap().decision_timeout,
                Duration::from_millis(millis)
            );
        }
    }
}
