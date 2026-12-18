use std::path::PathBuf;
use std::time::Duration;

use crate::adapter::Exit;

pub const DEFAULT_DECISION_TIMEOUT_MS: u64 = 300_000;
const MIN_DECISION_TIMEOUT_MS: u64 = 1_000;
const MAX_DECISION_TIMEOUT_MS: u64 = 300_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub node: PathBuf,
    pub zcode: PathBuf,
    pub observe_root: PathBuf,
    pub home: Option<PathBuf>,
    pub data_base: Option<PathBuf>,
    pub credentials: Option<PathBuf>,
    pub builtin_provider: Option<PathBuf>,
    pub personal_provider: Option<PathBuf>,
    pub decision_timeout: Duration,
    /// Con `--node-is-electron` (AD-054) `node` è l'eseguibile Electron di
    /// ZCode e il figlio riceve `ELECTRON_RUN_AS_NODE=1`: il runtime è quello
    /// dell'applicazione, senza un Node di sistema.
    pub node_is_electron: bool,
}

impl Config {
    pub fn parse<I, S>(args: I) -> Result<Self, Exit>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut node = None;
        let mut zcode = None;
        let mut observe_root = None;
        let mut home = None;
        let mut data_base = None;
        let mut credentials = None;
        let mut builtin_provider = None;
        let mut personal_provider = None;
        let mut decision_timeout_ms = DEFAULT_DECISION_TIMEOUT_MS;
        let mut node_is_electron = false;

        let mut iter = args.into_iter().map(Into::into);
        while let Some(flag) = iter.next() {
            let mut value = || -> Result<String, Exit> {
                iter.next()
                    .ok_or_else(|| Exit::usage(format!("missing value for {flag}")))
            };
            match flag.as_str() {
                // Opzione senza valore (AD-054): ripeterla non cambia nulla.
                "--node-is-electron" => node_is_electron = true,
                "--node" => node = Some(absolute_path("--node", &value()?)?),
                "--zcode" => zcode = Some(absolute_path("--zcode", &value()?)?),
                "--observe-root" => {
                    observe_root = Some(absolute_path("--observe-root", &value()?)?)
                }
                "--home" => home = Some(absolute_path("--home", &value()?)?),
                "--data-base" => data_base = Some(absolute_path("--data-base", &value()?)?),
                "--credentials" => credentials = Some(absolute_path("--credentials", &value()?)?),
                "--builtin-provider" => {
                    builtin_provider = Some(absolute_path("--builtin-provider", &value()?)?)
                }
                "--personal-provider" => {
                    personal_provider = Some(absolute_path("--personal-provider", &value()?)?)
                }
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
            node: require("--node", node)?,
            zcode: require("--zcode", zcode)?,
            observe_root: require("--observe-root", observe_root)?,
            home,
            data_base,
            credentials,
            builtin_provider,
            personal_provider,
            decision_timeout: Duration::from_millis(decision_timeout_ms),
            node_is_electron,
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
            "--node".into(),
            "/usr/local/bin/node".into(),
            "--zcode".into(),
            "/Applications/ZCode.app/Contents/Resources/glm/zcode.cjs".into(),
            "--observe-root".into(),
            "/tmp/work".into(),
        ]
    }

    #[test]
    fn parses_required_and_defaults() {
        let config = Config::parse(base()).unwrap();
        assert_eq!(config.observe_root, PathBuf::from("/tmp/work"));
        assert_eq!(config.decision_timeout, Duration::from_millis(300_000));
        assert!(config.home.is_none());
        // Senza `--node-is-electron` il figlio è un Node di sistema.
        assert!(!config.node_is_electron);
    }

    #[test]
    fn the_electron_flag_is_a_switch_that_takes_no_value() {
        // All'inizio, in mezzo e in fondo — mai fra un'opzione e il suo
        // valore —: l'opzione non consuma l'argomento che segue.
        for position in [0, 2, 4, 6] {
            let mut args = base();
            args.insert(position, "--node-is-electron".into());
            let config = Config::parse(args).expect("--node-is-electron accettato ovunque");
            assert!(config.node_is_electron, "posizione {position}");
            assert_eq!(config.node, PathBuf::from("/usr/local/bin/node"));
            assert_eq!(
                config.zcode,
                PathBuf::from("/Applications/ZCode.app/Contents/Resources/glm/zcode.cjs")
            );
            assert_eq!(config.observe_root, PathBuf::from("/tmp/work"));
        }
        // Ripeterla non è un errore.
        let mut args = base();
        args.extend(["--node-is-electron".into(), "--node-is-electron".into()]);
        assert!(
            Config::parse(args)
                .expect("opzione ripetuta")
                .node_is_electron
        );
    }

    #[test]
    fn rejects_relative_and_unknown() {
        let mut args = base();
        args.push("--home".into());
        args.push("relative".into());
        assert_eq!(Config::parse(args).unwrap_err().code, 2);

        let mut args = base();
        args.push("--bogus".into());
        assert_eq!(Config::parse(args).unwrap_err().code, 2);
    }

    #[test]
    fn clamps_timeout() {
        let mut args = base();
        args.push("--decision-timeout-ms".into());
        args.push("100".into());
        assert_eq!(Config::parse(args).unwrap_err().code, 2);
    }
}
