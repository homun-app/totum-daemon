//! I comandi `claude plugin` con cui Totum colloca e toglie il proprio plugin
//! (DA4b).
//!
//! Sono i comandi ufficiali di Claude Code, con `--json` dove esiste: il
//! risultato è una riga JSON su standard output, con `outcome` `ok` oppure
//! `failed` e, nel fallimento, il messaggio e un `failureCode`. Due codici non
//! sono fallimenti per Totum — `not_installed` alla disinstallazione e
//! `not_configured` alla rimozione del marketplace dicono che le cose sono
//! già come le vuole lo scollegamento — e così «Try again», dopo un passo
//! riuscito e uno no, riparte da lì.
//!
//! Una versione di Claude Code senza `--json` su un comando lo rifiuta come
//! opzione sconosciuta: il comando si ripete senza e decide il codice
//! d'uscita. Un comando che non risponde entro la scadenza è interrotto.
//!
//! Il processo eredita l'ambiente dell'utente: è quello con cui Claude Code
//! trova la propria configurazione.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::marketplace::MARKETPLACE_NAME;
use super::word;

/// L'identificativo del plugin, `plugin@marketplace`.
pub const PLUGIN_ID: &str = "totum@totum-local";

/// L'opzione che fa scrivere a Claude Code una riga JSON al posto del messaggio.
pub const JSON_FLAG: &str = "--json";

/// Quanto attendere un comando di `claude`: avvia la CLI di Node, ma non deve
/// mai tenere appesa l'interfaccia.
pub const TIMEOUT: Duration = Duration::from_secs(60);

/// Quanto passa fra due domande sul processo, mentre attende.
const POLL: Duration = Duration::from_millis(20);

const EXIT_OK: &str = "ok";
const EXIT_FAILED: &str = "failed";

/// Un comando `claude plugin`. Gli argomenti sono quelli che l'applicazione
/// esegue; [`command_line`] ne dà la forma mostrata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginCommand {
    /// `claude plugin marketplace add <cartella>`: dichiara il marketplace
    /// locale, nell'ambito dell'utente.
    MarketplaceAdd,
    /// `claude plugin install totum@totum-local --scope user`.
    Install,
    /// `claude plugin uninstall totum@totum-local --scope user`.
    Uninstall,
    /// `claude plugin marketplace remove totum-local`.
    MarketplaceRemove,
}

impl PluginCommand {
    /// Gli argomenti dopo il programma, senza [`JSON_FLAG`].
    pub fn arguments(self, marketplace: Option<&Path>) -> Vec<OsString> {
        let mut arguments = match self {
            Self::MarketplaceAdd => ["plugin", "marketplace", "add"]
                .map(OsString::from)
                .to_vec(),
            Self::MarketplaceRemove => ["plugin", "marketplace", "remove", MARKETPLACE_NAME]
                .map(OsString::from)
                .to_vec(),
            Self::Install => ["plugin", "install", PLUGIN_ID, "--scope", "user"]
                .map(OsString::from)
                .to_vec(),
            Self::Uninstall => ["plugin", "uninstall", PLUGIN_ID, "--scope", "user"]
                .map(OsString::from)
                .to_vec(),
        };
        if self == Self::MarketplaceAdd
            && let Some(marketplace) = marketplace
        {
            arguments.push(marketplace.as_os_str().to_owned());
        }
        arguments
    }

    /// I codici di fallimento con cui Claude Code dice che le cose sono già
    /// come le vuole il comando.
    fn already(self) -> &'static [&'static str] {
        match self {
            Self::Uninstall => &["not_installed"],
            Self::MarketplaceRemove => &["not_configured"],
            _ => &[],
        }
    }
}

/// Il comando come lo si scriverebbe: il programma, gli argomenti e
/// [`JSON_FLAG`].
pub fn command_line(program: &Path, arguments: &[OsString]) -> String {
    std::iter::once(program.as_os_str())
        .chain(arguments.iter().map(OsString::as_os_str))
        .chain([OsStr::new(JSON_FLAG)])
        .map(word)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Esegue un comando e ne verifica l'esito.
pub fn run(
    program: &Path,
    command: PluginCommand,
    marketplace: Option<&Path>,
    timeout: Duration,
) -> Result<(), String> {
    let arguments = command.arguments(marketplace);
    let mut with_json = arguments.clone();
    with_json.push(JSON_FLAG.into());
    let execution = execute(program, &with_json, timeout)?;
    match verdict(command, &execution.stdout) {
        Some(Verdict::Done | Verdict::Already) => Ok(()),
        Some(Verdict::Failed(message)) => Err(message),
        None if execution.success => Ok(()),
        // `--json` non esiste in questa versione di Claude Code, su questo
        // comando: lo si omette e decide il codice d'uscita.
        None if execution.rejects(JSON_FLAG) => {
            let execution = execute(program, &arguments, timeout)?;
            if execution.success {
                Ok(())
            } else {
                Err(execution.describe())
            }
        }
        None => Err(execution.describe()),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Done,
    Already,
    Failed(String),
}

/// L'esito che Claude Code scrive in una riga JSON di standard output, se
/// c'è: l'ultima che porta `outcome`.
fn verdict(command: PluginCommand, stdout: &str) -> Option<Verdict> {
    let document = stdout
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .find(|document| document.get("outcome").is_some_and(Value::is_string))?;
    match document.get("outcome").and_then(Value::as_str) {
        Some(EXIT_OK) => Some(Verdict::Done),
        Some(EXIT_FAILED) => {
            let code = document.get("failureCode").and_then(Value::as_str);
            if code.is_some_and(|code| command.already().contains(&code)) {
                return Some(Verdict::Already);
            }
            let message = document
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("failed without a message");
            Some(Verdict::Failed(format!(
                "{message} ({})",
                code.unwrap_or("no failure code")
            )))
        }
        other => Some(Verdict::Failed(format!("unexpected outcome {other:?}"))),
    }
}

/// Un comando eseguito, con il suo esito.
#[derive(Clone)]
struct Execution {
    success: bool,
    stdout: String,
    stderr: String,
}

impl Execution {
    /// Ciò che il comando ha detto, per il dettaglio dell'errore.
    fn describe(&self) -> String {
        let text = self.stderr.trim();
        if text.is_empty() {
            "failed without a message".to_owned()
        } else {
            text.to_owned()
        }
    }

    /// Vero per un comando rifiutato perché l'opzione non esiste.
    fn rejects(&self, flag: &str) -> bool {
        !self.success && self.stderr.contains("unknown option") && self.stderr.contains(flag)
    }
}

/// Avvia il programma. Su Linux `ETXTBSY` dice che un altro processo, nato
/// da un fork mentre il file veniva scritto, ne tiene ancora aperto il
/// descrittore in scrittura fino al proprio exec: un attimo, quindi si
/// riprova per poco prima di arrendersi.
fn spawn(program: &Path, arguments: &[OsString]) -> Result<std::process::Child, String> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match Command::new(program)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => return Ok(child),
            Err(error)
                if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && Instant::now() < deadline =>
            {
                thread::sleep(POLL);
            }
            Err(error) => return Err(format!("{}: {error}", program.display())),
        }
    }
}

/// Esegue il programma fino alla scadenza, leggendo ciò che scrive: il
/// processo è interrotto se non conclude.
fn execute(program: &Path, arguments: &[OsString], timeout: Duration) -> Result<Execution, String> {
    let mut child = spawn(program, arguments)?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("{}: stdout is not captured", program.display()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| format!("{}: stderr is not captured", program.display()))?;
    let (done, finished) = mpsc::channel();
    let out = Arc::new(Mutex::new(Vec::new()));
    let err = Arc::new(Mutex::new(Vec::new()));
    read_all(stdout, Arc::clone(&out), done.clone())?;
    read_all(stderr, Arc::clone(&err), done)?;

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "{} {}: timed out after {} s",
                        program.display(),
                        arguments
                            .iter()
                            .map(OsString::as_os_str)
                            .map(word)
                            .collect::<Vec<_>>()
                            .join(" "),
                        timeout.as_secs()
                    ));
                }
                thread::sleep(POLL);
            }
            Err(error) => return Err(format!("{}: {error}", program.display())),
        }
    };
    // Le letture finiscono quando si chiudono le condutture, con il processo.
    // Un processo nipote che le tenesse aperte non le farebbe finire: si
    // attende fino alla scadenza e poi vale quel che si è letto.
    let mut readers = 0;
    while readers < 2 {
        match finished.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(()) => readers += 1,
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
        }
    }
    Ok(Execution {
        success: status.success(),
        stdout: text(&out),
        stderr: text(&err),
    })
}

type Buffer = Arc<Mutex<Vec<u8>>>;

/// Legge il flusso fino alla fine, su un thread: la lettura blocca finché il
/// processo non chiude.
fn read_all(
    stream: impl Read + Send + 'static,
    buffer: Buffer,
    done: mpsc::Sender<()>,
) -> Result<(), String> {
    thread::Builder::new()
        .name("totum-desktop-claude-output".to_owned())
        .spawn(move || {
            let mut stream = stream;
            let mut chunk = [0u8; 4096];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => locked(&buffer).extend_from_slice(&chunk[..read]),
                }
            }
            let _ = done.send(());
        })
        .map_err(|error| format!("could not read the output of claude: {error}"))?;
    Ok(())
}

fn locked(buffer: &Buffer) -> MutexGuard<'_, Vec<u8>> {
    buffer.lock().unwrap_or_else(PoisonError::into_inner)
}

fn text(buffer: &Buffer) -> String {
    String::from_utf8_lossy(&locked(buffer)).into_owned()
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::path::PathBuf;

    use super::super::marketplace::{MARKETPLACE_NAME, PLUGIN_NAME};
    use super::super::testkit::scratch;
    use super::*;

    /// Il finto `claude`: registra gli argomenti e risponde come Claude Code
    /// secondo il modo scritto nel file `mode` della sua cartella — `ok`, se
    /// manca. Non è il `claude` vero e non tocca alcuna configurazione.
    #[cfg(unix)]
    const FAKE: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> '@LOG@'
mode=$(cat '@MODE@' 2>/dev/null)
case " $* " in
  *" plugin marketplace add "*) what=add ;;
  *" plugin install "*) what=install ;;
  *" plugin uninstall "*) what=uninstall ;;
  *" plugin marketplace remove "*) what=remove ;;
  *) what=other ;;
esac
case "$mode" in
  no-json*)
    for argument in "$@"; do
      if [ "$argument" = --json ]; then
        echo "error: unknown option '--json'" >&2
        exit 1
      fi
    done ;;
esac
[ "$mode" = hang ] && exec sleep 30
case "$mode/$what" in
  fail/install)
    echo '{"command":"install","outcome":"failed","plugin":"totum@totum-local","message":"Plugin not found","failureCode":"not_found"}'
    echo '✘ Failed to install plugin "totum@totum-local"' >&2
    exit 1 ;;
  already/uninstall) echo '{"command":"uninstall","outcome":"failed","message":"Plugin not found in installed plugins","failureCode":"not_installed"}'; exit 1 ;;
  already/remove) echo '{"command":"marketplace-remove","outcome":"failed","message":"Marketplace not found","failureCode":"not_configured"}'; exit 1 ;;
  no-json-fail/install) echo '✘ Failed to install plugin "totum@totum-local": not found' >&2; exit 1 ;;
  */other) echo 'not a plugin command' >&2; exit 2 ;;
  *) echo "{\"outcome\":\"ok\",\"what\":\"$what\"}" ;;
esac
"#;

    /// Un finto `claude` eseguibile: il programma, il suo registro degli
    /// argomenti e il file del modo.
    #[cfg(unix)]
    fn fake_claude(label: &str) -> (PathBuf, PathBuf, PathBuf) {
        let directory = scratch(label);
        let log = directory.join("claude.log");
        let mode = directory.join("mode");
        let program = directory.join(super::super::detect::CLAUDE);
        std::fs::write(
            &program,
            FAKE.replace("@LOG@", &log.display().to_string())
                .replace("@MODE@", &mode.display().to_string()),
        )
        .expect("finto claude");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
                .expect("eseguibile");
        }
        (program, log, mode)
    }

    #[cfg(unix)]
    fn logged(log: &Path) -> Vec<String> {
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[cfg(unix)]
    fn set_mode(mode: &Path, value: &str) {
        std::fs::write(mode, value).expect("modo");
    }

    fn words(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_identifiers_are_those_of_the_marketplace() {
        assert_eq!(PLUGIN_ID, format!("{PLUGIN_NAME}@{MARKETPLACE_NAME}"));
        assert_eq!(MARKETPLACE_NAME, "totum-local");
        assert_eq!(PLUGIN_NAME, "totum");
    }

    #[test]
    fn the_arguments_are_the_official_commands_and_the_line_shows_them_exactly() {
        let marketplace =
            Path::new("/Users/a/Library/Application Support/com.homun.totum/claude-marketplace");
        assert_eq!(
            PluginCommand::MarketplaceAdd.arguments(Some(marketplace)),
            words(&["plugin", "marketplace", "add"])
                .into_iter()
                .chain([marketplace.as_os_str().to_owned()])
                .collect::<Vec<_>>()
        );
        // La cartella serve solo al primo comando: agli altri non si aggiunge.
        assert_eq!(
            PluginCommand::MarketplaceAdd.arguments(None),
            words(&["plugin", "marketplace", "add"])
        );
        assert_eq!(
            PluginCommand::Install.arguments(Some(marketplace)),
            words(&["plugin", "install", "totum@totum-local", "--scope", "user"])
        );
        assert_eq!(
            PluginCommand::Uninstall.arguments(None),
            words(&[
                "plugin",
                "uninstall",
                "totum@totum-local",
                "--scope",
                "user"
            ])
        );
        assert_eq!(
            PluginCommand::MarketplaceRemove.arguments(None),
            words(&["plugin", "marketplace", "remove", "totum-local"])
        );

        // La riga mostrata è quella eseguita: `--json` compreso, e fra
        // virgolette ciò che ha spazi.
        let program = Path::new("/opt/homebrew/bin/claude");
        assert_eq!(
            command_line(program, &PluginCommand::Install.arguments(None)),
            "/opt/homebrew/bin/claude plugin install totum@totum-local --scope user --json"
        );
        assert_eq!(
            command_line(
                Path::new("/Users/a/claude code"),
                &PluginCommand::MarketplaceAdd.arguments(Some(marketplace))
            ),
            "\"/Users/a/claude code\" plugin marketplace add \
             \"/Users/a/Library/Application Support/com.homun.totum/claude-marketplace\" --json"
        );
        assert_eq!(
            command_line(program, &PluginCommand::MarketplaceRemove.arguments(None)),
            "/opt/homebrew/bin/claude plugin marketplace remove totum-local --json"
        );
    }

    #[cfg(unix)]
    #[test]
    fn connecting_runs_the_marketplace_command_and_then_the_install_one() {
        let (program, log, mode) = fake_claude("claude-sequence");
        let marketplace = scratch("claude-sequence-marketplace");
        assert_eq!(
            run(
                &program,
                PluginCommand::MarketplaceAdd,
                Some(&marketplace),
                TIMEOUT
            ),
            Ok(())
        );
        assert_eq!(
            run(
                &program,
                PluginCommand::Install,
                Some(&marketplace),
                TIMEOUT
            ),
            Ok(())
        );
        assert_eq!(
            logged(&log),
            [
                format!("plugin marketplace add {} --json", marketplace.display()),
                "plugin install totum@totum-local --scope user --json".to_owned(),
            ],
            "i comandi ufficiali, nell'ordine, con `--json`"
        );
        assert!(!mode.exists());
    }

    #[cfg(unix)]
    #[test]
    fn disconnecting_runs_the_uninstall_command_and_then_the_removal_one() {
        let (program, log, _) = fake_claude("claude-removal");
        assert_eq!(
            run(&program, PluginCommand::Uninstall, None, TIMEOUT),
            Ok(())
        );
        assert_eq!(
            run(&program, PluginCommand::MarketplaceRemove, None, TIMEOUT),
            Ok(())
        );
        assert_eq!(
            logged(&log),
            [
                "plugin uninstall totum@totum-local --scope user --json",
                "plugin marketplace remove totum-local --json",
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_command_gives_its_message_and_the_attempt_is_logged() {
        let (program, log, mode) = fake_claude("claude-failed");
        set_mode(&mode, "fail");
        assert_eq!(
            run(&program, PluginCommand::MarketplaceAdd, None, TIMEOUT),
            Ok(())
        );
        assert_eq!(
            run(&program, PluginCommand::Install, None, TIMEOUT),
            Err("Plugin not found (not_found)".to_owned()),
            "il messaggio è quello di Claude Code, col suo codice"
        );
        assert_eq!(logged(&log).len(), 2, "il comando è stato eseguito");
    }

    #[cfg(unix)]
    #[test]
    fn already_removed_is_the_outcome_that_disconnecting_wants() {
        let (program, log, mode) = fake_claude("claude-already");
        set_mode(&mode, "already");
        // Claude Code esce con 1 e dice che non c'è più nulla da togliere.
        assert_eq!(
            run(&program, PluginCommand::Uninstall, None, TIMEOUT),
            Ok(())
        );
        assert_eq!(
            run(&program, PluginCommand::MarketplaceRemove, None, TIMEOUT),
            Ok(())
        );
        assert_eq!(logged(&log).len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn without_json_the_command_is_repeated_without_the_option() {
        let (program, log, mode) = fake_claude("claude-no-json");
        set_mode(&mode, "no-json");
        assert_eq!(run(&program, PluginCommand::Install, None, TIMEOUT), Ok(()));
        assert_eq!(
            logged(&log),
            [
                "plugin install totum@totum-local --scope user --json",
                "plugin install totum@totum-local --scope user",
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn without_json_a_failure_is_its_error_line() {
        let (program, _, mode) = fake_claude("claude-plain-failure");
        set_mode(&mode, "no-json-fail");
        assert_eq!(
            run(&program, PluginCommand::Install, None, TIMEOUT),
            Err("✘ Failed to install plugin \"totum@totum-local\": not found".to_owned())
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_command_that_does_not_answer_is_stopped_at_the_deadline() {
        let (program, log, mode) = fake_claude("claude-hang");
        set_mode(&mode, "hang");
        let started = Instant::now();
        let error = run(
            &program,
            PluginCommand::Install,
            None,
            Duration::from_millis(1500),
        )
        .expect_err("scadenza");
        assert!(error.contains("timed out"), "{error}");
        assert!(error.contains("plugin install"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "il comando è stato interrotto, non atteso"
        );
        assert_eq!(
            logged(&log).len(),
            1,
            "il comando è partito prima della scadenza"
        );
    }

    #[test]
    fn a_program_that_cannot_start_is_an_error_that_names_it() {
        let missing = scratch("claude-missing").join("claude");
        let error = run(&missing, PluginCommand::Install, None, TIMEOUT).expect_err("assente");
        assert!(error.contains("claude"), "{error}");
    }

    #[test]
    fn the_verdict_is_read_from_the_last_json_line_with_an_outcome() {
        assert_eq!(verdict(PluginCommand::Install, ""), None);
        assert_eq!(verdict(PluginCommand::Install, "not json\n[1,2]"), None);
        assert_eq!(
            verdict(
                PluginCommand::Install,
                "[{\"id\":\"totum@totum-local\"}]\n{\"command\":\"install\",\"outcome\":\"ok\"}\n"
            ),
            Some(Verdict::Done)
        );
        assert!(matches!(
            verdict(
                PluginCommand::Uninstall,
                "{\"outcome\":\"failed\",\"message\":\"gone\",\"failureCode\":\"not_installed\"}"
            ),
            Some(Verdict::Already)
        ));
        // Lo stesso codice, su un comando diverso, resta un fallimento.
        assert_eq!(
            verdict(
                PluginCommand::Install,
                "{\"outcome\":\"failed\",\"message\":\"gone\",\"failureCode\":\"not_installed\"}"
            ),
            Some(Verdict::Failed("gone (not_installed)".to_owned()))
        );
        assert_eq!(
            verdict(PluginCommand::Install, "{\"outcome\":\"failed\"}"),
            Some(Verdict::Failed(
                "failed without a message (no failure code)".to_owned()
            ))
        );
        assert_eq!(
            verdict(PluginCommand::Install, "{\"outcome\":\"weird\"}"),
            Some(Verdict::Failed(
                "unexpected outcome Some(\"weird\")".to_owned()
            ))
        );
    }

    #[test]
    fn the_rejection_of_an_option_is_recognized_from_its_error() {
        let rejected = Execution {
            success: false,
            stdout: String::new(),
            stderr: "error: unknown option '--json'\n".to_owned(),
        };
        assert!(rejected.rejects(JSON_FLAG));
        assert_eq!(rejected.describe(), "error: unknown option '--json'");
        // Un comando riuscito, o fallito per un altro motivo, non lo è.
        assert!(
            !Execution {
                success: true,
                ..rejected.clone()
            }
            .rejects(JSON_FLAG)
        );
        let other = Execution {
            stderr: "✘ Failed".to_owned(),
            ..rejected
        };
        assert!(!other.rejects(JSON_FLAG));
        assert_eq!(
            Execution {
                success: false,
                stdout: "x".to_owned(),
                stderr: String::new()
            }
            .describe(),
            "failed without a message"
        );
    }
}
