//! Avviatore di Claude Code con il canale di Totum (M6.1) oppure di una
//! sessione in background di Totum (M6.2).
//!
//! In primo piano (`--channel-socket`) prepara una sessione nuova e avvia
//! `claude` come processo figlio:
//!
//! 1. genera un identificativo di sessione UUID v4 da `/dev/urandom`;
//! 2. scrive una configurazione MCP temporanea in una directory propria 0700
//!    dentro la directory temporanea di sistema, file 0600, che avvia il
//!    binario `totum-claude-channel` vicino all'avviatore;
//! 3. esegue `claude` con `--session-id`, `--mcp-config`, il caricamento del
//!    server `totum` come canale di sviluppo e gli argomenti dopo `--`.
//!
//! In entrambe le modalità, se `--plugin-dir` è presente, registra prima
//! l'avvio il socket degli hook accanto al plugin: il file è per-sessione e
//! prevale sulla variabile d'ambiente, che per una sessione background porta
//! l'ambiente congelato del processo di sfondo di `claude --bg`, non quello di
//! questo avvio.
//!
//! In background (`--background`) genera lo stesso identificativo e avvia
//! `claude --bg --name totum-<uuid>`: nessun `--session-id` (che `--bg`
//! ignora), nessuna configurazione MCP e nessuna directory temporanea. La
//! risposta arriverà con `claude --resume` sotto PTY (M6.2).
//!
//! L'avviatore attende il figlio, risale col suo codice d'uscita e rimuove la
//! configurazione temporanea in ogni caso. I cancelli di sviluppo, la fiducia
//! nel progetto e il consenso al server MCP restano all'utente nella UI.

#![deny(unsafe_code)]

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod imp {
    use std::ffi::{OsStr, OsString};
    use std::fs::{self, DirBuilder, OpenOptions};
    use std::io::{self, Read, Write};
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    use std::os::unix::process::ExitStatusExt;
    use std::path::{Path, PathBuf};
    use std::process::{self, Command, ExitStatus};

    use serde_json::json;

    const SERVER_NAME: &str = "totum";
    const CHANNEL_BINARY: &str = "totum-claude-channel";
    /// Prefisso del nome di una sessione background di Totum: la discovery
    /// dell'adapter riconosce le sue sessioni da questo.
    const BACKGROUND_PREFIX: &str = "totum-";

    const USAGE: &str = "uso: totum-claude --claude <percorso assoluto> \
--channel-socket <percorso assoluto> [--plugin-dir <percorso assoluto>] \
-- [argomenti di claude]\n     totum-claude --background --claude <percorso assoluto> \
[--plugin-dir <percorso assoluto>] -- [argomenti di claude]";

    struct Config {
        claude: PathBuf,
        mode: Mode,
        plugin_dir: Option<String>,
        pass_through: Vec<OsString>,
    }

    /// Come avviare Claude Code.
    enum Mode {
        /// In primo piano, con il canale di Totum e la sessione nuova (M6.1).
        Channel { socket: String },
        /// In background, con il nome `totum-<uuid>` (M6.2).
        Background,
    }

    pub(crate) fn main() {
        process::exit(run());
    }

    fn run() -> i32 {
        let Some(config) = parse(std::env::args_os().skip(1)) else {
            eprintln!("{USAGE}");
            return 2;
        };
        match &config.mode {
            Mode::Channel { socket } => run_channel(&config, socket),
            Mode::Background => run_background(&config),
        }
    }

    /// Primo piano: sessione nuova, canale MCP temporaneo, argomenti dopo `--`.
    fn run_channel(config: &Config, socket: &str) -> i32 {
        let Some(session_id) = new_session_id() else {
            return 1;
        };
        let server = match channel_server_path() {
            Some(path) => path,
            None => {
                eprintln!("totum-claude: percorso di {CHANNEL_BINARY} non determinabile");
                return 1;
            }
        };
        let Some(directory) = prepare_directory(&session_id) else {
            eprintln!("totum-claude: directory temporanea non creata");
            return 1;
        };
        if let Err(error) = record_hook_socket(config) {
            remove_directory(&directory);
            eprintln!("totum-claude: socket degli hook non registrato: {error}");
            return 1;
        }
        let config_path = directory.join("mcp.json");
        if let Err(error) = write_mcp_config(&config_path, &server, socket, &session_id) {
            remove_directory(&directory);
            eprintln!("totum-claude: configurazione MCP non scritta: {error}");
            return 1;
        }
        let status = spawn_claude(config, &session_id, &config_path);
        remove_directory(&directory);
        exit_code(status, "claude non avviato")
    }

    /// Background: `claude --bg --name totum-<uuid>` con gli argomenti dopo `--`.
    /// Nessuna configurazione MCP e nessuna directory temporanea.
    fn run_background(config: &Config) -> i32 {
        let Some(session_id) = new_session_id() else {
            return 1;
        };
        if let Err(error) = record_hook_socket(config) {
            eprintln!("totum-claude: socket degli hook non registrato: {error}");
            return 1;
        }
        let mut command = Command::new(&config.claude);
        command
            .arg("--bg")
            .arg("--name")
            .arg(format!("{BACKGROUND_PREFIX}{session_id}"));
        if let Some(plugin_dir) = &config.plugin_dir {
            command.arg("--plugin-dir").arg(plugin_dir);
        }
        command.args(&config.pass_through);
        exit_code(command.status(), "claude non avviato")
    }

    /// Scrive accanto al plugin il percorso del socket degli hook dell'avvio
    /// corrente: il file è per-sessione, mentre la variabile d'ambiente non
    /// raggiunge per forza gli hook di una sessione background e può portare un
    /// percorso vecchio. Senza variabile un file rimasto da un avvio precedente
    /// viene rimosso, così non prevale su ciò che gli hook ricevono davvero.
    fn record_hook_socket(config: &Config) -> io::Result<()> {
        let Some(plugin_dir) = &config.plugin_dir else {
            return Ok(());
        };
        let record = Path::new(plugin_dir).join(totum_adapter_claude_code::hook::SOCKET_FILE);
        let socket = std::env::var_os(totum_adapter_claude_code::hook::SOCKET_ENV)
            .filter(|value| !value.is_empty());
        write_socket_file(&record, socket.as_deref())
    }

    fn write_socket_file(record: &Path, socket: Option<&OsStr>) -> io::Result<()> {
        let Some(socket) = socket else {
            return match fs::remove_file(record) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        };
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(record)?;
        file.write_all(socket.as_encoded_bytes())?;
        file.write_all(b"\n")
    }

    /// Genera un identificativo di sessione UUID v4; `None` con la diagnosi già
    /// scritta.
    fn new_session_id() -> Option<String> {
        match uuid_v4() {
            Ok(value) => Some(value),
            Err(error) => {
                eprintln!("totum-claude: identificativo di sessione non generato: {error}");
                None
            }
        }
    }

    /// Il codice d'uscita del figlio; un avvio fallito è un errore.
    fn exit_code(status: io::Result<ExitStatus>, what: &str) -> i32 {
        match status {
            Ok(status) => match status.code() {
                Some(code) => code,
                // Terminato da un segnale: la convenzione della shell resta 128+n.
                None => 128 + status.signal().unwrap_or(0),
            },
            Err(error) => {
                eprintln!("totum-claude: {what}: {error}");
                1
            }
        }
    }

    fn parse(mut args: impl Iterator<Item = OsString>) -> Option<Config> {
        let mut claude: Option<PathBuf> = None;
        let mut channel_socket: Option<String> = None;
        let mut plugin_dir: Option<String> = None;
        let mut background = false;
        loop {
            let flag = args.next()?;
            if flag == "--" {
                break;
            }
            if flag == "--background" {
                if background {
                    return None;
                }
                background = true;
                continue;
            }
            let value = args.next()?;
            // Un percorso va in JSON e negli argomenti del figlio: deve essere UTF-8.
            let value_text = value.to_str()?;
            match flag.to_str()? {
                "--claude" if claude.is_none() => {
                    let path = PathBuf::from(value);
                    if !path.is_absolute() {
                        return None;
                    }
                    claude = Some(path);
                }
                "--channel-socket" if channel_socket.is_none() => {
                    if !Path::new(value_text).is_absolute() {
                        return None;
                    }
                    channel_socket = Some(value_text.to_owned());
                }
                "--plugin-dir" if plugin_dir.is_none() => {
                    if !Path::new(value_text).is_absolute() {
                        return None;
                    }
                    plugin_dir = Some(value_text.to_owned());
                }
                _ => return None,
            }
        }
        let mode = match (background, channel_socket) {
            // In background il canale non esiste: `--channel-socket` è un errore.
            (true, None) => Mode::Background,
            (false, Some(socket)) => Mode::Channel { socket },
            _ => return None,
        };
        Some(Config {
            claude: claude?,
            mode,
            plugin_dir,
            pass_through: args.collect(),
        })
    }

    /// UUID v4 da `/dev/urandom`, esadecimale minuscolo.
    fn uuid_v4() -> io::Result<String> {
        let mut bytes = [0u8; 16];
        fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        let mut text = String::with_capacity(36);
        for (index, byte) in bytes.iter().enumerate() {
            if matches!(index, 4 | 6 | 8 | 10) {
                text.push('-');
            }
            text.push_str(&format!("{byte:02x}"));
        }
        Ok(text)
    }

    /// Il server di canale è il binario vicino all'avviatore.
    fn channel_server_path() -> Option<PathBuf> {
        let current = std::env::current_exe().ok()?;
        let directory = current.parent()?;
        Some(directory.join(CHANNEL_BINARY))
    }

    fn prepare_directory(session_id: &str) -> Option<PathBuf> {
        let directory = std::env::temp_dir().join(format!("totum-claude-{session_id}"));
        DirBuilder::new().mode(0o700).create(&directory).ok()?;
        Some(directory)
    }

    fn write_mcp_config(
        path: &Path,
        server: &Path,
        socket: &str,
        session_id: &str,
    ) -> io::Result<()> {
        let command = server
            .to_str()
            .ok_or_else(|| io::Error::other("percorso del server non UTF-8"))?;
        let document = json!({
            "mcpServers": {
                SERVER_NAME: {
                    "command": command,
                    "args": ["--socket", socket, "--session-id", session_id],
                }
            }
        });
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        serde_json::to_writer(&mut file, &document)?;
        file.write_all(b"\n")?;
        file.sync_all()
    }

    fn spawn_claude(
        config: &Config,
        session_id: &str,
        config_path: &Path,
    ) -> io::Result<process::ExitStatus> {
        let mut command = Command::new(&config.claude);
        command
            .arg("--session-id")
            .arg(session_id)
            .arg("--mcp-config")
            .arg(config_path)
            .arg("--dangerously-load-development-channels")
            .arg(format!("server:{SERVER_NAME}"));
        if let Some(plugin_dir) = &config.plugin_dir {
            command.arg("--plugin-dir").arg(plugin_dir);
        }
        command.args(&config.pass_through);
        // L'ambiente è ereditato: il socket degli hook arriva al plugin.
        command.status()
    }

    fn remove_directory(directory: &Path) {
        let _ = fs::remove_dir_all(directory);
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::unix::fs::PermissionsExt;

        #[test]
        fn the_launcher_records_the_socket_beside_the_plugin() {
            let dir = std::env::temp_dir().join(format!(
                "tm62-record-{}-{}",
                process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or_default()
            ));
            let plugin = dir.join("plugin");
            fs::create_dir_all(&plugin).expect("directory di prova");
            let record = plugin.join(totum_adapter_claude_code::hook::SOCKET_FILE);
            write_socket_file(&record, Some(OsStr::new("/t/s/h.sock"))).expect("scrittura");
            assert_eq!(fs::read_to_string(&record).expect("file"), "/t/s/h.sock\n");
            let mode = fs::metadata(&record).expect("file").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            // Un valore precedente più lungo viene troncato.
            write_socket_file(&record, Some(OsStr::new("/x"))).expect("riscrittura");
            assert_eq!(fs::read_to_string(&record).expect("file"), "/x\n");
            // Senza var(--plugin-dir) o senza variabile non resta nulla.
            write_socket_file(&record, None).expect("rimozione");
            assert!(!record.exists());
            write_socket_file(&record, None).expect("assenza tollerata");
            let without_plugin = Config {
                claude: PathBuf::from("/nonexistent"),
                mode: Mode::Background,
                plugin_dir: None,
                pass_through: Vec::new(),
            };
            record_hook_socket(&without_plugin).expect("nessuna registrazione");
            let _ = fs::remove_dir_all(&dir);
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
