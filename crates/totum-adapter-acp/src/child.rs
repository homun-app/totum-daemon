//! Avvio del processo dell'agente e suo ambiente.
//!
//! L'host avvia l'adapter con l'ambiente vuoto e l'adapter fa lo stesso con
//! l'agente: dopo `env_clear` il figlio riceve soltanto `HOME`, se richiesta,
//! `PATH`, se richiesta, e `NO_COLOR=1`. Nessun'altra variabile — né token, né
//! chiavi, né la configurazione dell'utente che avvia il daemon — gli arriva
//! attraverso l'adapter.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::args::Config;

/// Ambiente del figlio, in funzione a sé per poterlo provare senza avviare
/// nulla.
pub fn environment(cfg: &Config) -> BTreeMap<&'static str, OsString> {
    let mut environment = BTreeMap::new();
    if let Some(home) = &cfg.home {
        environment.insert("HOME", home.as_os_str().to_owned());
    }
    if let Some(path) = &cfg.path {
        environment.insert("PATH", path.clone());
    }
    environment.insert("NO_COLOR", OsString::from("1"));
    environment
}

/// Comando dell'agente: eseguibile, argomenti dell'utente, argomenti del
/// profilo, directory di lavoro sulla radice osservata, standard input e
/// output incanalati, standard error scartato.
pub fn command(cfg: &Config, root: &Path) -> Command {
    let mut command = Command::new(&cfg.agent);
    command
        .args(&cfg.agent_args)
        .args(cfg.profile.agent_args)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command.env_clear();
    for (name, value) in environment(cfg) {
        command.env(name, value);
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    fn config(home: Option<&str>, path: Option<&str>) -> Config {
        Config {
            profile: crate::args::Profile::GEMINI,
            agent: PathBuf::from("/usr/local/bin/gemini"),
            agent_args: vec!["--debug".to_string()],
            observe_root: PathBuf::from("/tmp/work"),
            home: home.map(PathBuf::from),
            path: path.map(OsString::from),
            hook_socket: None,
            decision_timeout: Duration::from_secs(5),
        }
    }

    #[test]
    fn the_environment_holds_only_the_three_variables() {
        let empty = environment(&config(None, None));
        assert_eq!(
            empty.into_iter().collect::<Vec<_>>(),
            vec![("NO_COLOR", OsString::from("1"))]
        );

        let full = environment(&config(Some("/Users/someone"), Some("/usr/bin")));
        assert_eq!(
            full.into_iter().collect::<Vec<_>>(),
            vec![
                ("HOME", OsString::from("/Users/someone")),
                ("NO_COLOR", OsString::from("1")),
                ("PATH", OsString::from("/usr/bin")),
            ]
        );
    }

    #[test]
    fn the_command_is_built_from_the_profile() {
        // `get_args`, `get_envs` e `get_current_dir` leggono ciò che è stato
        // impostato senza avviare nulla.
        let command = command(
            &config(Some("/Users/someone"), None),
            Path::new("/tmp/work"),
        );
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, vec!["--debug", "--acp"]);
        assert_eq!(command.get_current_dir(), Some(Path::new("/tmp/work")));
        let envs: Vec<(&std::ffi::OsStr, Option<&std::ffi::OsStr>)> = command.get_envs().collect();
        assert_eq!(envs.len(), 2, "{envs:?}");
        assert!(command.get_envs().any(|(name, value)| {
            name == "HOME" && value == Some(&OsString::from("/Users/someone"))
        }));
        assert!(
            command
                .get_envs()
                .any(|(name, value)| { name == "NO_COLOR" && value == Some(&OsString::from("1")) })
        );
        // `env_clear` è stato chiamato: nessuna variabile è rimossa a mano.
        assert!(command.get_envs().all(|(_, value)| value.is_some()));
        assert_eq!(
            command.get_program(),
            std::ffi::OsStr::new("/usr/local/bin/gemini")
        );
    }
}
