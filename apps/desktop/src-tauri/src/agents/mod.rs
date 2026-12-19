//! Gli agenti che Totum sa collegare (DA4b): Claude Code e ZCode.
//!
//! Il processo Rust è l'unico che guarda il file system e parla con `claude`:
//! la webview riceve le righe — dove sono gli strumenti, se questa build può
//! collegarli e che cosa cambierebbe — e chiede i flussi.
//!
//! - [`detect`]: dove sono `claude` e ZCode su questo computer;
//! - [`marketplace`]: il marketplace locale del plugin di Claude Code;
//! - [`claude`]: i comandi `claude plugin` che installano e tolgono il plugin;
//! - [`survey`]: le righe verso la webview; [`connect`] e [`disconnect`]: i
//!   flussi.
//!
//! Collegare un agente scrive la sua voce in `adapters.json` con lo schema di
//! DA4 — il daemon è fermato se risponde, la modifica avviene sotto il lock e
//! il daemon è riavviato se era in esecuzione — e, per Claude Code, installa
//! prima il plugin con il sistema ufficiale dei plugin. Un passo che non
//! riesce lascia gli altri come sono: l'errore dice quale ([`Step`]), perché i
//! passi riusciti si ripetono senza effetto e «Try again» riparte da lì.
//!
//! Da DA7d la riga di Claude Code dice anche di che versione è la copia
//! dell'hook nel marketplace ([`Hook`]): dopo un aggiornamento dell'applicazione
//! [`refresh_hook`] la ricompone dal pacchetto nuovo, e se non ci riesce la
//! riga invita a ricollegare. Claude Code 2.1.332 legge il plugin sul posto
//! dalla cartella del marketplace — verificato dal vivo con una
//! `CLAUDE_CONFIG_DIR` temporanea: `claude plugin install` non aggiorna un
//! plugin già installato alla stessa versione, e un hook `SessionStart` gira
//! con `CLAUDE_PLUGIN_ROOT` uguale a quella cartella —, quindi ricomporre basta.
//!
//! Le funzioni sono bloccanti — i comandi di `claude`, l'arresto e la
//! prontezza del daemon — e girano fuori dal thread dell'interfaccia.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use totum_daemon::administration::{self, AdapterEntry, Adapters};

use super::daemon::{self, DaemonError, DaemonView, Monitor, Step};

mod claude;
mod detect;
mod marketplace;
#[cfg(test)]
mod testkit;

use claude::command_line;
pub use claude::{PluginCommand, TIMEOUT as CLAUDE_TIMEOUT};
pub use detect::{APPLICATIONS as SYSTEM_APPLICATIONS, CLAUDE, SYSTEM_DIRECTORIES};
pub use marketplace::DIRECTORY as MARKETPLACE_DIRECTORY;

/// Variabile che, in sviluppo, punta alla cartella dei binari degli adapter.
pub const ADAPTERS_VARIABLE: &str = "TOTUM_ADAPTERS_DIR";

/// Massima lunghezza del percorso del socket degli hook, in byte. Il socket
/// deve entrare in `sockaddr_un` — 103 byte utili su macOS — e un percorso più
/// lungo si rifiuta prima di installare qualsiasi cosa.
pub const MAX_HOOK_SOCKET_BYTES: usize = 100;

/// Il socket degli hook dell'adapter di Claude Code, nella radice di stato.
pub const HOOK_SOCKET_FILE: &str = "claude-hook.sock";

/// Il dettaglio quando la cartella dei dati dell'applicazione non si legge.
const DATA_UNREADABLE: &str = "the data folder of the application is not readable";

/// Gli agenti che Totum sa collegare. Il nome sul filo è quello della voce in
/// `adapters.json` e dell'adapter nel riepilogo dell'hub.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Agent {
    /// Claude Code, con il plugin e i suoi hook.
    #[serde(rename = "claude-code")]
    ClaudeCode,
    /// ZCode, con il suo `app-server`.
    #[serde(rename = "zcode")]
    ZCode,
}

impl Agent {
    pub const ALL: [Agent; 2] = [Agent::ClaudeCode, Agent::ZCode];

    /// Il nome della voce in `adapters.json`: quello della tabella chiusa
    /// della libreria, che l'hub riconosce.
    pub fn adapter_name(self) -> &'static str {
        match self {
            Self::ClaudeCode => administration::CLAUDE_CODE_ADAPTER,
            Self::ZCode => administration::ZCODE_ADAPTER,
        }
    }

    /// Lo strumento dell'agente, come lo si nomina in un messaggio.
    pub fn tool(self) -> &'static str {
        match self {
            Self::ClaudeCode => CLAUDE,
            Self::ZCode => detect::ZCODE_APP,
        }
    }

    /// Su questo sistema l'agente ha il suo adapter: Claude Code su macOS e
    /// Linux, ZCode soltanto su macOS.
    pub fn support(self) -> Support {
        match self {
            Self::ClaudeCode if cfg!(any(target_os = "macos", target_os = "linux")) => {
                Support::Supported
            }
            Self::ClaudeCode => Support::NotOnWindows,
            Self::ZCode if cfg!(target_os = "macos") => Support::Supported,
            Self::ZCode => Support::NotOnSystem,
        }
    }

    /// I binari che questa build deve avere per collegare l'agente.
    fn binaries(self) -> &'static [&'static str] {
        match self {
            Self::ClaudeCode => &["totum-adapter-claude-code", marketplace::HOOK_BINARY],
            Self::ZCode => &["totum-adapter-zcode"],
        }
    }
}

/// Se, e perché no, un agente si può collegare su questo sistema.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Support {
    Supported,
    /// L'adapter è soltanto macOS e Linux.
    NotOnWindows,
    /// L'adapter è soltanto macOS.
    NotOnSystem,
}

/// Le cartelle e l'ambiente con cui si cercano gli strumenti e si compongono
/// le modifiche: in produzione sono quelli dell'applicazione, nelle prove
/// cartelle temporanee.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Places {
    /// La cartella dell'account.
    pub home: PathBuf,
    /// La cartella dei dati dell'applicazione, dove si compone il
    /// marketplace; `None` se non si legge.
    pub data: Option<PathBuf>,
    /// La radice di stato del daemon, nominale.
    pub state_root: PathBuf,
    /// La cartella delle applicazioni di sistema, dove si cerca ZCode.
    pub applications: PathBuf,
    /// Le cartelle di sistema in cui si cerca `claude`, dopo quelle della
    /// casa e prima di quelle del `PATH`.
    pub system_directories: Vec<PathBuf>,
    /// Il `PATH` dell'applicazione.
    pub path: Option<OsString>,
    /// Il valore della variabile [`ADAPTERS_VARIABLE`].
    pub adapters_variable: Option<OsString>,
    /// La cartella dell'eseguibile dell'applicazione.
    pub executable_directory: Option<PathBuf>,
}

impl Places {
    /// Le cartelle e l'ambiente di questo processo, con le tre cartelle che
    /// l'applicazione conosce per conto suo — la casa dell'account, l'area
    /// dati dell'applicazione e la radice di stato del daemon — e il resto
    /// letto dall'ambiente: è lo stesso elenco che il comando `uninstall_run`
    /// legge da Tauri, così la forma da riga di comando della disinstallazione
    /// (DA7f), che non lo avvia, trova le stesse cose.
    pub fn environment(home: PathBuf, data: Option<PathBuf>, state_root: PathBuf) -> Self {
        Self {
            home,
            data,
            state_root,
            applications: Path::new(SYSTEM_APPLICATIONS).to_path_buf(),
            system_directories: SYSTEM_DIRECTORIES
                .iter()
                .map(|directory| Path::new(directory).to_path_buf())
                .collect(),
            path: std::env::var_os("PATH"),
            adapters_variable: std::env::var_os(ADAPTERS_VARIABLE),
            executable_directory: std::env::current_exe()
                .ok()
                .and_then(|path| path.parent().map(Path::to_path_buf)),
        }
    }
}

/// La cartella dei binari degli adapter: la variabile
/// [`ADAPTERS_VARIABLE`], in sviluppo, altrimenti accanto all'eseguibile
/// dell'applicazione — dove li metteranno i pacchetti di DA7.
struct Binaries {
    directory: PathBuf,
}

impl Binaries {
    fn resolve(places: &Places) -> Result<Self, DaemonError> {
        let directory = match &places.adapters_variable {
            Some(value) if !value.is_empty() => PathBuf::from(value),
            _ => places.executable_directory.clone().ok_or_else(|| {
                DaemonError::internal("the path of the running application is not readable")
            })?,
        };
        Ok(Self { directory })
    }

    /// Un binario dell'adapter; se manca, l'errore lo dice invece di lasciare
    /// fallire l'avvio più tardi.
    fn file(&self, name: &str) -> Result<PathBuf, DaemonError> {
        let path = self.directory.join(binary_name(name));
        if !path.is_file() {
            return Err(DaemonError::AgentBinaryMissing { path });
        }
        Ok(path)
    }
}

fn binary_name(name: &str) -> String {
    #[cfg(windows)]
    {
        format!("{name}.exe")
    }
    #[cfg(not(windows))]
    {
        name.to_owned()
    }
}

/// La voce che `adapters.json` riceve per un agente: programma e argomenti.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub program: String,
    pub arguments: Vec<String>,
}

/// Che cosa è una modifica esatta: la webview la etichetta nella sua lingua.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeKind {
    /// Un comando eseguito.
    Command,
    /// Un file scritto.
    File,
    /// Una voce aggiunta a `adapters.json`.
    Adapter,
    /// Una voce tolta da `adapters.json`.
    Removal,
}

/// Una modifica esatta: il comando, il percorso o la voce, com'è.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeView {
    pub kind: ChangeKind,
    pub text: String,
}

/// La riga di un agente verso la webview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentView {
    pub id: Agent,
    pub support: Support,
    /// Questa build ha i binari per collegarlo.
    pub available: bool,
    /// Dove è lo strumento, se è sul computer.
    pub found: Option<String>,
    /// La voce è in `adapters.json`.
    pub configured: bool,
    /// Che cosa cambia collegandolo, nell'ordine in cui avviene.
    pub connect: Vec<ChangeView>,
    /// Che cosa cambia scollegandolo; vuoto se non è collegato.
    pub disconnect: Vec<ChangeView>,
    /// La copia dell'hook di Claude Code (DA7d): `None` per chi non ha hook e
    /// per Claude Code non collegato.
    pub hook: Option<Hook>,
}

/// La copia dell'hook di Claude Code nel marketplace locale, per chi lo ha
/// collegato (DA7d).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Hook {
    /// Composta da questa versione dell'applicazione.
    Current,
    /// Da un'altra versione: quella che l'ha composta, se il documento la
    /// ricorda. Ricollegare la ricompone.
    Stale { version: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentsView {
    pub agents: Vec<AgentView>,
}

/// Le righe degli agenti con le voci che sono davvero in `adapters.json`,
/// letto senza lock e senza creare nulla. `hook_version` è la versione
/// dell'applicazione che `settings.json` ricorda aver composto la copia
/// dell'hook di Claude Code.
pub fn scan(places: &Places, hook_version: Option<&str>) -> Result<AgentsView, DaemonError> {
    Ok(survey(
        places,
        &daemon::offline::adapters_config()?,
        hook_version,
    ))
}

/// Le righe degli agenti per le voci date: guarda soltanto il file system.
pub fn survey(places: &Places, adapters: &Adapters, hook_version: Option<&str>) -> AgentsView {
    let binaries = Binaries::resolve(places).ok();
    AgentsView {
        agents: Agent::ALL
            .iter()
            .map(|agent| describe(*agent, places, binaries.as_ref(), adapters, hook_version))
            .collect(),
    }
}

fn describe(
    agent: Agent,
    places: &Places,
    binaries: Option<&Binaries>,
    adapters: &Adapters,
    hook_version: Option<&str>,
) -> AgentView {
    let support = agent.support();
    let available = support == Support::Supported
        && binaries.is_some_and(|binaries| {
            agent
                .binaries()
                .iter()
                .all(|name| binaries.file(name).is_ok())
        });
    let tool = if support == Support::Supported {
        detect(agent, places)
    } else {
        None
    };
    let entry = binaries.and_then(|binaries| entry(agent, places, binaries, tool.as_deref()).ok());
    let current = adapters.get(agent.adapter_name());
    let connect = match (&tool, &entry) {
        (Some(tool), Some(entry)) => connect_changes(agent, places, tool, entry),
        _ => Vec::new(),
    };
    AgentView {
        id: agent,
        support,
        available,
        found: tool.as_ref().map(|tool| tool.display().to_string()),
        configured: current.is_some(),
        connect,
        disconnect: disconnect_changes(agent, tool.as_deref(), current),
        hook: match (agent, current.is_some()) {
            (Agent::ClaudeCode, true) => Some(hook_state(places, binaries, hook_version)),
            _ => None,
        },
    }
}

/// Com'è la copia dell'hook di Claude Code nel marketplace locale: di questa
/// versione se il documento ricorda che l'ha composta questa e, quando i due
/// binari si leggono, se la copia è quella del pacchetto.
fn hook_state(places: &Places, binaries: Option<&Binaries>, composed_by: Option<&str>) -> Hook {
    let composed_here = composed_by == Some(crate::VERSION);
    let same_bytes = match (&places.data, binaries) {
        (Some(data), Some(binaries)) => {
            let copy = marketplace::directory(Some(data));
            match (
                std::fs::read(marketplace::hook_binary(&copy)).ok(),
                binaries
                    .file(marketplace::HOOK_BINARY)
                    .ok()
                    .and_then(|path| std::fs::read(path).ok()),
            ) {
                (Some(copy), Some(packaged)) => copy == packaged,
                // Senza copia non c'è hook da far girare: è vecchia.
                (None, _) => false,
                // Il pacchetto non si legge: resta la memoria del documento.
                _ => true,
            }
        }
        _ => true,
    };
    if composed_here && same_bytes {
        Hook::Current
    } else {
        Hook::Stale {
            version: composed_by.map(str::to_owned),
        }
    }
}

/// Rinfresca la copia dell'hook dopo un aggiornamento dell'applicazione
/// (DA7d): se `claude-code` è abilitato in `adapters.json`, ricompone il
/// marketplace dal pacchetto nuovo — l'hook, il plugin e il file del socket —
/// senza toccare la voce né il daemon. `Ok(false)`: Claude Code non è
/// collegato e non c'è nulla da fare.
pub fn refresh_hook(places: &Places) -> Result<bool, DaemonError> {
    let adapters = daemon::offline::adapters_config()?;
    if adapters.get(Agent::ClaudeCode.adapter_name()).is_none() {
        return Ok(false);
    }
    let binaries = Binaries::resolve(places)?;
    let hook_binary = binaries.file(marketplace::HOOK_BINARY)?;
    let directory = marketplace::directory(places.data.as_deref());
    marketplace::compose(&directory, &hook_socket(&places.state_root), &hook_binary)
        .map_err(DaemonError::Marketplace)?;
    Ok(true)
}

/// Dove è lo strumento dell'agente, su questo sistema.
fn detect(agent: Agent, places: &Places) -> Option<PathBuf> {
    match agent {
        Agent::ClaudeCode => detect::claude_in(
            &places.home,
            &places.system_directories,
            places.path.as_deref(),
        ),
        Agent::ZCode => detect::zcode_in(&places.home, &places.applications),
    }
}

/// Il socket degli hook dell'adapter di Claude Code: nella radice di stato.
pub fn hook_socket(state_root: &Path) -> PathBuf {
    state_root.join(HOOK_SOCKET_FILE)
}

/// Il percorso del socket entra in `sockaddr_un`?
pub fn check_hook_socket(path: &Path) -> Result<(), DaemonError> {
    let bytes = path.as_os_str().len();
    if bytes > MAX_HOOK_SOCKET_BYTES {
        return Err(DaemonError::HookSocketPath {
            path: path.to_path_buf(),
            bytes,
            limit: MAX_HOOK_SOCKET_BYTES,
        });
    }
    Ok(())
}

/// La voce che `adapters.json` riceve per l'agente, con i binari di questa
/// build e lo strumento trovato. Per Claude Code è
/// `totum-adapter-claude-code --claude <claude> --observe-root <home>
/// --hook-socket <socket>`; per ZCode è `totum-adapter-zcode --node <ZCode>
/// --node-is-electron --zcode <zcode.cjs> --observe-root <home>`.
fn entry(
    agent: Agent,
    places: &Places,
    binaries: &Binaries,
    tool: Option<&Path>,
) -> Result<Entry, DaemonError> {
    let tool = tool.ok_or(DaemonError::AgentNotFound(agent))?;
    // Il documento della libreria è testo: un percorso che non lo è non si
    // può scrivere, e lo si dice prima di installare qualsiasi cosa.
    let text = |path: &Path| {
        path.to_str().map(str::to_owned).ok_or_else(|| {
            DaemonError::internal(format!("{}: the path is not valid UTF-8", path.display()))
        })
    };
    let mut arguments: Vec<String> = Vec::new();
    let program = match agent {
        Agent::ClaudeCode => {
            let socket = hook_socket(&places.state_root);
            check_hook_socket(&socket)?;
            for (flag, path) in [
                ("--claude", tool.to_path_buf()),
                ("--observe-root", places.home.clone()),
                ("--hook-socket", socket),
            ] {
                arguments.push(flag.to_owned());
                arguments.push(text(&path)?);
            }
            binaries.file("totum-adapter-claude-code")?
        }
        Agent::ZCode => {
            for (flag, path) in [
                ("--node", tool.join(detect::ZCODE_EXECUTABLE)),
                ("--zcode", tool.join(detect::ZCODE_CLI)),
                ("--observe-root", places.home.clone()),
            ] {
                arguments.push(flag.to_owned());
                arguments.push(text(&path)?);
            }
            // Il runtime è l'Elettrone di ZCode: lo dice subito dopo `--node`.
            arguments.insert(2, "--node-is-electron".to_owned());
            binaries.file("totum-adapter-zcode")?
        }
    };
    Ok(Entry {
        program: text(&program)?,
        arguments,
    })
}

/// Toglie la cartella locale del marketplace dall'area dati
/// dell'applicazione: è la disinstallazione (DA6). Senza area dati non c'è
/// nulla da togliere; ciò che l'applicazione non ha composto resta.
pub fn remove_marketplace(data: Option<&Path>) -> Result<(), String> {
    let Some(data) = data else {
        return Ok(());
    };
    marketplace::remove(&marketplace::directory(Some(data))).map_err(|error| error.to_string())
}

/// Tutto ciò che serve a collegare un agente, verificato prima di toccare
/// qualsiasi cosa.
#[derive(Debug)]
struct Plan {
    /// Lo strumento: `claude` oppure il pacchetto di ZCode.
    tool: PathBuf,
    entry: Entry,
    /// La cartella del marketplace, per Claude Code.
    marketplace: Option<PathBuf>,
    hook_socket: PathBuf,
    hook_binary: PathBuf,
}

impl Plan {
    fn resolve(agent: Agent, places: &Places) -> Result<Self, DaemonError> {
        if agent.support() != Support::Supported {
            return Err(DaemonError::AgentUnsupported(agent));
        }
        let binaries = Binaries::resolve(places)?;
        let tool = detect(agent, places).ok_or(DaemonError::AgentNotFound(agent))?;
        let entry = entry(agent, places, &binaries, Some(&tool))?;
        Ok(match agent {
            Agent::ClaudeCode => Self {
                hook_binary: binaries.file(marketplace::HOOK_BINARY)?,
                marketplace: Some(marketplace::directory(places.data.as_deref())),
                hook_socket: hook_socket(&places.state_root),
                tool,
                entry,
            },
            Agent::ZCode => Self {
                tool,
                entry,
                marketplace: None,
                hook_socket: PathBuf::new(),
                hook_binary: PathBuf::new(),
            },
        })
    }
}

/// Collega un agente: per Claude Code compone il marketplace e installa il
/// plugin con i comandi ufficiali, poi scrive la voce in `adapters.json` con
/// lo schema di DA4 — il daemon è fermato se risponde e riavviato se era in
/// esecuzione. Un passo che non riesce lascia gli altri come sono.
pub fn connect(
    monitor: &Monitor,
    places: &Places,
    agent: Agent,
    binary: impl FnOnce() -> Result<PathBuf, DaemonError>,
) -> Result<DaemonView, DaemonError> {
    let plan = Plan::resolve(agent, places)?;
    // La voce si scrive per ultima, ma ha bisogno della radice di stato: senza
    // — un account su cui il daemon non ha mai girato — non si installa
    // nemmeno il plugin. L'applicazione non la crea: è il daemon, al primo
    // avvio.
    daemon::offline::require_root()?;
    if agent == Agent::ClaudeCode {
        let directory = plan.marketplace.clone().unwrap_or_default();
        marketplace::compose(
            plan.marketplace
                .as_deref()
                .ok_or(DaemonError::Marketplace(DATA_UNREADABLE.to_owned()))?,
            &plan.hook_socket,
            &plan.hook_binary,
        )
        .map_err(DaemonError::Marketplace)
        .map_err(|refusal| step(Step::Marketplace, refusal))?;
        for command in [PluginCommand::MarketplaceAdd, PluginCommand::Install] {
            claude::run(&plan.tool, command, Some(&directory), CLAUDE_TIMEOUT)
                .map_err(DaemonError::Claude)
                .map_err(|refusal| step(Step::Plugin, refusal))?;
        }
    }
    enable(monitor, binary, agent.adapter_name(), &plan.entry)
}

/// Scollega un agente: per Claude Code toglie il plugin con i comandi
/// ufficiali, poi toglie la voce da `adapters.json` — senza conferma, perché
/// toglie capacità — con lo schema di DA4.
pub fn disconnect(
    monitor: &Monitor,
    places: &Places,
    agent: Agent,
    binary: impl FnOnce() -> Result<PathBuf, DaemonError>,
) -> Result<DaemonView, DaemonError> {
    if agent == Agent::ClaudeCode {
        let claude = claude_to_disconnect(places)?;
        for command in [PluginCommand::Uninstall, PluginCommand::MarketplaceRemove] {
            claude::run(&claude, command, None, CLAUDE_TIMEOUT)
                .map_err(DaemonError::Claude)
                .map_err(|refusal| step(Step::Plugin, refusal))?;
        }
    }
    disable(monitor, binary, agent.adapter_name())
}

/// Il `claude` con cui si toglie il plugin: senza, lo scollegamento si ferma
/// al suo primo passo e la voce resta.
fn claude_to_disconnect(places: &Places) -> Result<PathBuf, DaemonError> {
    detect(Agent::ClaudeCode, places)
        .ok_or_else(|| step(Step::Plugin, DaemonError::AgentNotFound(Agent::ClaudeCode)))
}

/// L'errore di un passo: la categoria resta quella dell'errore, il passo si
/// aggiunge.
fn step(step: Step, refusal: impl Into<DaemonError>) -> DaemonError {
    DaemonError::FailedStep {
        step,
        refusal: Box::new(refusal.into()),
    }
}

fn enable(
    monitor: &Monitor,
    binary: impl FnOnce() -> Result<PathBuf, DaemonError>,
    name: &str,
    entry: &Entry,
) -> Result<DaemonView, DaemonError> {
    daemon::offline::enable_adapter(monitor, binary, name, &entry.program, &entry.arguments)
        .map_err(|error| match error {
            // La modifica è scritta: è il riavvio che non è riuscito.
            DaemonError::RestartFailed(_) => step(Step::Restart, error),
            _ => step(Step::Adapter, error),
        })
}

fn disable(
    monitor: &Monitor,
    binary: impl FnOnce() -> Result<PathBuf, DaemonError>,
    name: &str,
) -> Result<DaemonView, DaemonError> {
    daemon::offline::disable_adapter(monitor, binary, name).map_err(|error| match error {
        DaemonError::RestartFailed(_) => step(Step::Restart, error),
        _ => step(Step::Adapter, error),
    })
}

/// Che cosa cambia collegando l'agente, nell'ordine in cui avviene.
fn connect_changes(agent: Agent, places: &Places, tool: &Path, entry: &Entry) -> Vec<ChangeView> {
    let mut changes = Vec::new();
    if agent == Agent::ClaudeCode {
        let directory = marketplace::directory(places.data.as_deref());
        changes.push(ChangeView::command(
            tool,
            PluginCommand::MarketplaceAdd,
            Some(&directory),
        ));
        changes.push(ChangeView::command(tool, PluginCommand::Install, None));
        changes.extend(marketplace::files(&directory).map(ChangeView::file));
    }
    changes.push(ChangeView::adapter(agent.adapter_name(), entry));
    changes
}

/// Che cosa cambia scollegando un agente collegato, nell'ordine in cui
/// avviene; senza `claude` i comandi restano come si scriverebbero a mano.
fn disconnect_changes(
    agent: Agent,
    tool: Option<&Path>,
    current: Option<&AdapterEntry>,
) -> Vec<ChangeView> {
    let Some(current) = current else {
        return Vec::new();
    };
    let mut changes = Vec::new();
    if agent == Agent::ClaudeCode {
        let claude = tool.map_or_else(|| PathBuf::from(CLAUDE), Path::to_path_buf);
        changes.push(ChangeView::command(&claude, PluginCommand::Uninstall, None));
        changes.push(ChangeView::command(
            &claude,
            PluginCommand::MarketplaceRemove,
            None,
        ));
    }
    changes.push(ChangeView {
        kind: ChangeKind::Removal,
        text: entry_line(&current.name, &current.program, &current.arguments),
    });
    changes
}

/// Una voce come la si scriverebbe: `nome programma argomenti…`.
fn entry_line(name: &str, program: &str, arguments: &[String]) -> String {
    let line = std::iter::once(program)
        .chain(arguments.iter().map(String::as_str))
        .map(|value| word(OsStr::new(value)))
        .collect::<Vec<_>>()
        .join(" ");
    format!("{name}: {line}")
}

impl ChangeView {
    fn command(program: &Path, command: PluginCommand, marketplace: Option<&Path>) -> Self {
        Self {
            kind: ChangeKind::Command,
            text: command_line(program, &command.arguments(marketplace)),
        }
    }

    fn file(path: PathBuf) -> Self {
        Self {
            kind: ChangeKind::File,
            text: path.display().to_string(),
        }
    }

    fn adapter(name: &str, entry: &Entry) -> Self {
        Self {
            kind: ChangeKind::Adapter,
            text: entry_line(name, &entry.program, &entry.arguments),
        }
    }
}

/// Una parola come si scrive sulla riga di comando: fra virgolette, con le
/// virgolette protette, se contiene spazi o virgolette.
fn word(value: &OsStr) -> String {
    let text = value.to_string_lossy();
    if text.contains([' ', '\t', '\n', '"']) {
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        text.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use totum_daemon::administration;
    use totum_daemon::platform::PlatformError;

    use super::super::daemon::{CommandError, ErrorKind};
    use super::testkit::{file, scratch};
    use super::*;

    /// Un computer finto, con tutto ciò che serve a entrambi gli agenti:
    /// `claude` nella casa, ZCode nella casa e i tre binari degli adapter.
    struct Fakes {
        scratch: PathBuf,
        home: PathBuf,
        adapters: PathBuf,
        claude: PathBuf,
        app: PathBuf,
    }

    fn fakes(label: &str) -> Fakes {
        let scratch = scratch(label);
        let home = scratch.join("home");
        let adapters = scratch.join("adapters");
        let claude = file(&home.join(".local/bin").join(CLAUDE), true);
        let app = home.join("Applications").join(detect::ZCODE_APP);
        file(&app.join(detect::ZCODE_EXECUTABLE), true);
        file(&app.join(detect::ZCODE_CLI), true);
        for name in [
            "totum-adapter-claude-code",
            marketplace::HOOK_BINARY,
            "totum-adapter-zcode",
        ] {
            file(&adapters.join(name), true);
        }
        Fakes {
            scratch,
            home,
            adapters,
            claude,
            app,
        }
    }

    impl Fakes {
        fn places(&self) -> Places {
            Places {
                home: self.home.clone(),
                data: Some(self.scratch.join("data")),
                // La radice di stato è soltanto un percorso: corta, perché il
                // socket degli hook deve stare entro il limite.
                state_root: short_state_root(),
                applications: self.scratch.join("Applications"),
                // Nessuna cartella di sistema: un `claude` vero non si trova.
                system_directories: Vec::new(),
                path: None,
                adapters_variable: Some(self.adapters.clone().into_os_string()),
                executable_directory: None,
            }
        }
    }

    /// Una radice di stato corta e univoca, che non esiste: nelle prove di
    /// queste funzioni è soltanto una componente di un percorso.
    fn short_state_root() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let unique = format!(
            "totum-agents-state-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        #[cfg(unix)]
        {
            PathBuf::from("/tmp").join(unique)
        }
        #[cfg(not(unix))]
        {
            std::env::temp_dir().join(unique)
        }
    }

    #[test]
    fn the_agents_are_named_as_their_entries_and_follow_the_system() {
        assert_eq!(Agent::ClaudeCode.adapter_name(), "claude-code");
        assert_eq!(Agent::ZCode.adapter_name(), "zcode");
        assert_eq!(Agent::ClaudeCode.tool(), "claude");
        assert_eq!(Agent::ZCode.tool(), "ZCode.app");
        // I nomi sono quelli della tabella chiusa della libreria.
        assert_eq!(
            administration::declared_identity(Agent::ClaudeCode.adapter_name()),
            Some(("claude-code", "cli"))
        );
        assert_eq!(
            administration::declared_identity(Agent::ZCode.adapter_name()),
            Some(("zcode", "app-server"))
        );
        // Sul filo: il nome della voce.
        assert_eq!(
            serde_json::to_value(Agent::ClaudeCode).expect("serializzabile"),
            "claude-code"
        );
        assert_eq!(
            serde_json::from_value::<Agent>(serde_json::json!("zcode")).expect("letto"),
            Agent::ZCode
        );
        assert!(serde_json::from_value::<Agent>(serde_json::json!("codex")).is_err());

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        assert_eq!(Agent::ClaudeCode.support(), Support::Supported);
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        assert_eq!(Agent::ClaudeCode.support(), Support::NotOnWindows);
        #[cfg(target_os = "macos")]
        assert_eq!(Agent::ZCode.support(), Support::Supported);
        #[cfg(not(target_os = "macos"))]
        assert_eq!(Agent::ZCode.support(), Support::NotOnSystem);
    }

    #[test]
    fn both_agents_get_their_entry_in_adapters_json() {
        let fakes = fakes("entries");
        let places = fakes.places();
        let binaries = Binaries::resolve(&places).expect("cartella dei binari");
        let claude = entry(Agent::ClaudeCode, &places, &binaries, Some(&fakes.claude))
            .expect("voce di Claude Code");
        assert_eq!(
            claude.program,
            fakes
                .adapters
                .join("totum-adapter-claude-code")
                .display()
                .to_string()
        );
        assert_eq!(
            claude.arguments,
            [
                "--claude",
                &fakes.claude.display().to_string(),
                "--observe-root",
                &fakes.home.display().to_string(),
                "--hook-socket",
                &places
                    .state_root
                    .join("claude-hook.sock")
                    .display()
                    .to_string(),
            ]
        );
        // La voce passa la validazione della libreria: è quella che l'hub
        // leggerà.
        let mut adapters = administration::Adapters::empty();
        adapters
            .enable(
                Agent::ClaudeCode.adapter_name(),
                &claude.program,
                &claude.arguments,
            )
            .expect("la libreria accetta la voce");

        let zcode =
            entry(Agent::ZCode, &places, &binaries, Some(&fakes.app)).expect("voce di ZCode");
        assert_eq!(
            zcode.program,
            fakes
                .adapters
                .join("totum-adapter-zcode")
                .display()
                .to_string()
        );
        assert_eq!(
            zcode.arguments,
            [
                "--node",
                &fakes
                    .app
                    .join(detect::ZCODE_EXECUTABLE)
                    .display()
                    .to_string(),
                "--node-is-electron",
                "--zcode",
                &fakes.app.join(detect::ZCODE_CLI).display().to_string(),
                "--observe-root",
                &fakes.home.display().to_string(),
            ],
            "il runtime è l'Elettrone di ZCode, con ELECTRON_RUN_AS_NODE"
        );
        adapters
            .enable(
                Agent::ZCode.adapter_name(),
                &zcode.program,
                &zcode.arguments,
            )
            .expect("la libreria accetta la voce");

        std::fs::remove_dir_all(&fakes.scratch).ok();
    }

    #[test]
    fn the_hook_socket_lives_in_the_state_root_and_refuses_paths_over_the_limit() {
        assert_eq!(
            hook_socket(Path::new("/stato")),
            Path::new("/stato").join(HOOK_SOCKET_FILE)
        );
        // Il limite è quello della specifica, sotto i 103 byte di `sun_path`.
        assert_eq!(MAX_HOOK_SOCKET_BYTES, 100);
        // Soltanto aritmetica di percorsi: la cartella non esiste e non si
        // tocca nulla.
        let base = Path::new("/tmp");
        let fits = base.join("x".repeat(MAX_HOOK_SOCKET_BYTES - base.as_os_str().len() - 1));
        assert_eq!(fits.as_os_str().len(), MAX_HOOK_SOCKET_BYTES);
        assert!(check_hook_socket(&fits).is_ok());
        let over = base.join(format!(
            "{}y",
            "x".repeat(MAX_HOOK_SOCKET_BYTES - base.as_os_str().len() - 1)
        ));
        assert_eq!(over.as_os_str().len(), MAX_HOOK_SOCKET_BYTES + 1);
        let error = check_hook_socket(&over).expect_err("troppo lungo");
        assert!(
            matches!(
                &error,
                DaemonError::HookSocketPath { path, bytes, limit }
                    if *path == over && *bytes == MAX_HOOK_SOCKET_BYTES + 1 && *limit == MAX_HOOK_SOCKET_BYTES
            ),
            "{error:?}"
        );
        let error = CommandError::from(error);
        assert_eq!(error.kind, ErrorKind::HookSocketPath);
        assert!(
            error.message.ends_with(&format!(
                "{} bytes, limit {MAX_HOOK_SOCKET_BYTES}",
                MAX_HOOK_SOCKET_BYTES + 1
            )),
            "{}",
            error.message
        );
        assert_eq!(error.step, None);
    }

    #[test]
    fn a_missing_binary_a_missing_tool_or_a_long_socket_is_a_typed_error() {
        let fakes = fakes("typed-errors");
        let places = fakes.places();
        let binaries = Binaries::resolve(&places).expect("cartella dei binari");

        // Lo strumento che manca.
        let error = entry(Agent::ClaudeCode, &places, &binaries, None).expect_err("senza claude");
        assert!(matches!(
            error,
            DaemonError::AgentNotFound(Agent::ClaudeCode)
        ));
        assert_eq!(CommandError::from(error).kind, ErrorKind::AgentNotFound);

        // Un binario dell'adapter che manca: lo dice col percorso cercato.
        let _ = std::fs::remove_file(fakes.adapters.join(marketplace::HOOK_BINARY));
        let error = Plan::resolve(Agent::ClaudeCode, &places).expect_err("senza l'hook");
        assert!(
            matches!(
                &error,
                DaemonError::AgentBinaryMissing { path } if *path == fakes.adapters.join(marketplace::HOOK_BINARY)
            ),
            "{error:?}"
        );
        assert_eq!(
            CommandError::from(error).kind,
            ErrorKind::AgentBinaryMissing
        );

        // Il socket troppo lungo: rifiutato prima di installare qualsiasi
        // cosa, e per entrambe le vie.
        let long = fakes.scratch.join("l".repeat(120));
        let mut places = places.clone();
        places.state_root = long.clone();
        let binaries = Binaries::resolve(&places).expect("cartella dei binari");
        let error = entry(Agent::ClaudeCode, &places, &binaries, Some(&fakes.claude))
            .expect_err("socket lungo");
        assert!(matches!(error, DaemonError::HookSocketPath { .. }));
        let error = Plan::resolve(Agent::ClaudeCode, &places).expect_err("socket lungo");
        assert!(matches!(error, DaemonError::HookSocketPath { .. }));
        // ZCode non ha hook: la sua voce non dipende dalla radice.
        assert!(entry(Agent::ZCode, &places, &binaries, Some(&fakes.app)).is_ok());

        std::fs::remove_dir_all(&fakes.scratch).ok();
    }

    #[test]
    fn the_binaries_come_from_the_variable_or_beside_the_executable() {
        let fakes = fakes("binaries");
        let beside = fakes.scratch.join("app");
        file(&beside.join("totum-adapter-zcode"), true);
        let with = Places {
            adapters_variable: Some(fakes.adapters.clone().into_os_string()),
            executable_directory: Some(beside.clone()),
            ..fakes.places()
        };
        assert_eq!(
            Binaries::resolve(&with)
                .expect("cartella")
                .file(marketplace::HOOK_BINARY)
                .expect("hook nella variabile"),
            fakes.adapters.join(marketplace::HOOK_BINARY)
        );
        // Senza la variabile — anche vuota — accanto all'eseguibile.
        for variable in [None, Some(OsString::new())] {
            let places = Places {
                adapters_variable: variable,
                executable_directory: Some(beside.clone()),
                ..fakes.places()
            };
            let binaries = Binaries::resolve(&places).expect("cartella");
            assert_eq!(
                binaries.file("totum-adapter-zcode").expect("accanto"),
                beside.join("totum-adapter-zcode")
            );
            let error = binaries
                .file("totum-adapter-claude-code")
                .expect_err("manca");
            assert!(
                matches!(&error, DaemonError::AgentBinaryMissing { path } if *path == beside.join("totum-adapter-claude-code")),
                "{error:?}"
            );
        }
        // Senza l'una e senza l'altra non c'è dove cercare.
        let nowhere = Places {
            adapters_variable: None,
            executable_directory: None,
            ..fakes.places()
        };
        assert!(matches!(
            Binaries::resolve(&nowhere),
            Err(DaemonError::Internal(_))
        ));
        assert!(
            survey(&nowhere, &administration::Adapters::empty(), None)
                .agents
                .iter()
                .all(|agent| !agent.available && agent.connect.is_empty())
        );
        std::fs::remove_dir_all(&fakes.scratch).ok();
    }

    #[test]
    fn the_survey_names_the_exact_changes_of_connecting_and_disconnecting() {
        let fakes = fakes("survey");
        let places = fakes.places();
        let empty = administration::Adapters::empty();
        let claude_path = fakes.claude.display().to_string();
        let app_path = fakes.app.display().to_string();

        let view = survey(&places, &empty, None);
        let [claude, zcode] = [&view.agents[0], &view.agents[1]];
        // Dove l'agente non ha l'adapter la riga lo dice e non offre nulla.
        for agent in [claude, zcode] {
            assert_eq!(agent.support, agent.id.support());
            if agent.support != Support::Supported {
                assert!(!agent.available);
                assert_eq!(agent.found, None);
                assert!(agent.connect.is_empty());
                assert!(agent.disconnect.is_empty());
            } else {
                assert!(agent.available);
                assert!(agent.found.is_some());
            }
            assert!(!agent.configured);
            assert!(
                agent.disconnect.is_empty(),
                "non collegato: nulla da togliere"
            );
        }
        assert_eq!(claude.id, Agent::ClaudeCode);
        assert_eq!(zcode.id, Agent::ZCode);

        let data = fakes.scratch.join("data");
        let directory = data.join(marketplace::DIRECTORY);
        if claude.support == Support::Supported {
            assert_eq!(claude.found.as_deref(), Some(claude_path.as_str()));
            assert_eq!(
                claude.connect,
                [
                    ChangeView {
                        kind: ChangeKind::Command,
                        text: format!(
                            "{claude_path} plugin marketplace add {} --json",
                            directory.display()
                        ),
                    },
                    ChangeView {
                        kind: ChangeKind::Command,
                        text: format!(
                            "{claude_path} plugin install totum@totum-local --scope user --json"
                        ),
                    },
                    ChangeView {
                        kind: ChangeKind::File,
                        text: directory
                            .join(".claude-plugin/marketplace.json")
                            .display()
                            .to_string(),
                    },
                    ChangeView {
                        kind: ChangeKind::File,
                        text: directory
                            .join("totum/.claude-plugin/plugin.json")
                            .display()
                            .to_string(),
                    },
                    ChangeView {
                        kind: ChangeKind::File,
                        text: directory
                            .join("totum/hooks/hooks.json")
                            .display()
                            .to_string(),
                    },
                    ChangeView {
                        kind: ChangeKind::File,
                        text: directory
                            .join("totum/bin/totum-claude-hook")
                            .display()
                            .to_string(),
                    },
                    ChangeView {
                        kind: ChangeKind::File,
                        text: directory
                            .join("totum/totum-hook.socket")
                            .display()
                            .to_string(),
                    },
                    ChangeView {
                        kind: ChangeKind::Adapter,
                        text: format!(
                            "claude-code: {} --claude {claude_path} --observe-root {} --hook-socket {}",
                            fakes.adapters.join("totum-adapter-claude-code").display(),
                            fakes.home.display(),
                            places.state_root.join("claude-hook.sock").display()
                        ),
                    },
                ],
                "prima i comandi, poi i file, poi la voce"
            );
        }
        if zcode.support == Support::Supported {
            assert_eq!(zcode.found.as_deref(), Some(app_path.as_str()));
            assert_eq!(
                zcode.connect,
                [ChangeView {
                    kind: ChangeKind::Adapter,
                    text: format!(
                        "zcode: {} --node {} --node-is-electron --zcode {} --observe-root {}",
                        fakes.adapters.join("totum-adapter-zcode").display(),
                        fakes.app.join(detect::ZCODE_EXECUTABLE).display(),
                        fakes.app.join(detect::ZCODE_CLI).display(),
                        fakes.home.display()
                    ),
                }]
            );
        }

        // Con la voce nel documento: collegato, e le modifiche inverse tolgono
        // la voce com'è — non quella che si scriverebbe ora.
        let program = fakes
            .adapters
            .join("totum-adapter-zcode")
            .display()
            .to_string();
        let mut adapters = administration::Adapters::empty();
        adapters
            .enable(
                Agent::ZCode.adapter_name(),
                &program,
                &["--node".to_owned(), "/vecchio/node".to_owned()],
            )
            .expect("abilitazione");
        let view = survey(&places, &adapters, None);
        let zcode = &view.agents[1];
        assert!(zcode.configured);
        assert_eq!(
            zcode.disconnect,
            [ChangeView {
                kind: ChangeKind::Removal,
                text: format!("zcode: {program} --node /vecchio/node"),
            }]
        );
        assert!(
            view.agents[0].disconnect.is_empty(),
            "Claude Code non è collegato"
        );

        // Sul filo, in camelCase.
        let json = serde_json::to_value(&view).expect("serializzabile");
        assert_eq!(json["agents"][1]["id"], "zcode");
        assert_eq!(json["agents"][1]["configured"], true);
        assert_eq!(json["agents"][1]["disconnect"][0]["kind"], "removal");
        // Chi non ha hook, o non è collegato, non ne dice nulla.
        assert_eq!(json["agents"][0]["hook"], serde_json::Value::Null);
        assert_eq!(json["agents"][1]["hook"], serde_json::Value::Null);

        std::fs::remove_dir_all(&fakes.scratch).ok();
    }

    #[test]
    fn the_disconnect_changes_name_the_official_commands_even_without_claude() {
        let fakes = fakes("disconnect-changes");
        let mut adapters = administration::Adapters::empty();
        adapters
            .enable(
                Agent::ClaudeCode.adapter_name(),
                "/percorso/totum-adapter-claude-code",
                &[],
            )
            .expect("abilitazione");
        let current = adapters.get(Agent::ClaudeCode.adapter_name());
        // Con `claude`: il suo percorso; senza: il nome con cui lo si scrive.
        assert_eq!(
            disconnect_changes(Agent::ClaudeCode, Some(&fakes.claude), current)[0].text,
            format!(
                "{} plugin uninstall totum@totum-local --scope user --json",
                fakes.claude.display()
            )
        );
        let bare = disconnect_changes(Agent::ClaudeCode, None, current);
        assert_eq!(
            bare.iter().map(|change| change.kind).collect::<Vec<_>>(),
            [
                ChangeKind::Command,
                ChangeKind::Command,
                ChangeKind::Removal
            ]
        );
        assert_eq!(
            bare[0].text,
            "claude plugin uninstall totum@totum-local --scope user --json"
        );
        assert_eq!(
            bare[1].text,
            "claude plugin marketplace remove totum-local --json"
        );
        assert_eq!(
            bare[2].text,
            "claude-code: /percorso/totum-adapter-claude-code"
        );
        assert!(disconnect_changes(Agent::ZCode, None, None).is_empty());
        std::fs::remove_dir_all(&fakes.scratch).ok();
    }

    #[test]
    fn without_claude_disconnecting_stops_at_its_first_step() {
        let fakes = fakes("no-claude");
        // Il `claude` della casa di prova sparisce: senza cartelle di sistema
        // e senza `PATH`, non ce n'è nessuno.
        std::fs::remove_file(&fakes.claude).expect("claude via");
        let error = claude_to_disconnect(&fakes.places()).expect_err("senza claude");
        let error = CommandError::from(error);
        assert_eq!(
            (error.step, error.kind),
            (Some(Step::Plugin), ErrorKind::AgentNotFound)
        );
        assert_eq!(error.message, "claude");
        // Con `claude` al suo posto, è quello.
        file(&fakes.claude, true);
        assert_eq!(
            claude_to_disconnect(&fakes.places()).expect("claude c'è"),
            fakes.claude
        );
        std::fs::remove_dir_all(&fakes.scratch).ok();
    }

    #[test]
    fn the_hook_copy_is_of_the_version_that_composed_it_and_of_the_package() {
        let fakes = fakes("hook");
        let places = fakes.places();
        let empty = administration::Adapters::empty();
        let mut adapters = empty.clone();
        adapters
            .enable(
                Agent::ClaudeCode.adapter_name(),
                "/p/totum-adapter-claude-code",
                &[],
            )
            .expect("abilitazione");

        // Non collegato, ZCode sempre: niente da dire.
        assert_eq!(
            survey(&places, &empty, Some(crate::VERSION)).agents[0].hook,
            None
        );
        assert_eq!(
            survey(&places, &adapters, Some(crate::VERSION)).agents[1].hook,
            None
        );
        // Collegato ma senza copia: è vecchia, e la versione è quella che il
        // documento ricorda — niente, o un'altra.
        assert_eq!(
            survey(&places, &adapters, None).agents[0].hook,
            Some(Hook::Stale { version: None })
        );
        assert_eq!(
            survey(&places, &adapters, Some("0.0.1")).agents[0].hook,
            Some(Hook::Stale {
                version: Some("0.0.1".to_owned())
            })
        );
        // Ricordare questa versione non basta, se la copia manca.
        assert_eq!(
            survey(&places, &adapters, Some(crate::VERSION)).agents[0].hook,
            Some(Hook::Stale {
                version: Some(crate::VERSION.to_owned())
            })
        );

        // Composta dal pacchetto da questa versione: è attuale.
        let directory = marketplace::directory(places.data.as_deref());
        compose_for_test(
            &directory,
            &hook_socket(&places.state_root),
            &fakes.adapters.join(marketplace::HOOK_BINARY),
        );
        assert_eq!(
            survey(&places, &adapters, Some(crate::VERSION)).agents[0].hook,
            Some(Hook::Current)
        );
        // Di un'altra versione, con la copia uguale: è vecchia lo stesso.
        assert_eq!(
            survey(&places, &adapters, Some("0.0.1")).agents[0].hook,
            Some(Hook::Stale {
                version: Some("0.0.1".to_owned())
            })
        );
        // Di questa versione, con una copia cambiata: è vecchia.
        std::fs::write(marketplace::hook_binary(&directory), b"cambiata").expect("copia");
        assert_eq!(
            survey(&places, &adapters, Some(crate::VERSION)).agents[0].hook,
            Some(Hook::Stale {
                version: Some(crate::VERSION.to_owned())
            })
        );

        // Sul filo.
        assert_eq!(
            serde_json::to_value(Hook::Current).expect("serializzabile"),
            serde_json::json!({ "state": "current" })
        );
        assert_eq!(
            serde_json::to_value(Hook::Stale {
                version: Some("0.0.1".to_owned())
            })
            .expect("serializzabile"),
            serde_json::json!({ "state": "stale", "version": "0.0.1" })
        );
        assert_eq!(
            serde_json::to_value(Hook::Stale { version: None }).expect("serializzabile"),
            serde_json::json!({ "state": "stale", "version": null })
        );

        std::fs::remove_dir_all(&fakes.scratch).ok();
    }

    /// Compone il marketplace come fa il collegamento, per la prova dello
    /// stato della copia.
    fn compose_for_test(directory: &Path, socket: &Path, source: &Path) {
        marketplace::compose(directory, socket, source).expect("composizione");
    }

    #[test]
    fn a_word_is_quoted_only_when_it_needs_it() {
        let quoted = |value: &str| word(OsStr::new(value));
        assert_eq!(quoted("totum@totum-local"), "totum@totum-local");
        assert_eq!(quoted("/usr/local/bin/claude"), "/usr/local/bin/claude");
        assert_eq!(quoted("C:\\bin"), "C:\\bin");
        assert_eq!(
            quoted("/Users/a/Library/Application Support/Totum"),
            "\"/Users/a/Library/Application Support/Totum\""
        );
        assert_eq!(quoted("a\"b"), "\"a\\\"b\"");
        assert_eq!(quoted("/A B\\C \"D\""), "\"/A B\\\\C \\\"D\\\"\"");
        assert_eq!(
            entry_line(
                "zcode",
                "/p/totum-adapter-zcode",
                &["--node".to_owned(), "/A B/ZCode".to_owned()]
            ),
            "zcode: /p/totum-adapter-zcode --node \"/A B/ZCode\""
        );
    }

    #[test]
    fn every_step_failure_keeps_its_category_and_names_the_step() {
        let base = CommandError::from(DaemonError::Claude("nope".to_owned()));
        assert_eq!(base.kind, ErrorKind::PluginCommand);
        assert_eq!(base.message, "nope");
        assert_eq!(base.step, None);
        let json = serde_json::to_value(&base).expect("serializzabile");
        assert!(json.get("step").is_none(), "{json}");

        let failed = CommandError::from(step(
            Step::Plugin,
            DaemonError::AgentNotFound(Agent::ClaudeCode),
        ));
        assert_eq!(failed.kind, ErrorKind::AgentNotFound);
        assert_eq!(failed.step, Some(Step::Plugin));
        let json = serde_json::to_value(&failed).expect("serializzabile");
        assert_eq!(json["step"], "plugin");

        let restart = CommandError::from(step(
            Step::Restart,
            DaemonError::RestartFailed("exit code 1".to_owned()),
        ));
        assert_eq!(restart.kind, ErrorKind::RestartFailed);
        assert_eq!(restart.step, Some(Step::Restart));
        let refused = CommandError::from(step(Step::Adapter, DaemonError::Elevated));
        assert_eq!(refused.kind, ErrorKind::Elevated);
        assert_eq!(refused.step, Some(Step::Adapter));

        let unsupported = CommandError::from(DaemonError::AgentUnsupported(Agent::ZCode));
        assert_eq!(unsupported.kind, ErrorKind::AgentUnsupported);
        assert_eq!(unsupported.message, "zcode");
        let missing = CommandError::from(DaemonError::AgentBinaryMissing {
            path: Path::new("/app/totum-claude-hook").to_path_buf(),
        });
        assert_eq!(missing.kind, ErrorKind::AgentBinaryMissing);
        assert_eq!(missing.message, "/app/totum-claude-hook");
        let market = CommandError::from(DaemonError::Marketplace("x".to_owned()));
        assert_eq!(market.kind, ErrorKind::Marketplace);

        // `adapters.json` illeggibile o rifiutato ha una categoria propria;
        // ciò che è della piattaforma — il lock di un altro programma, per
        // esempio — mantiene la sua.
        let broken = CommandError::from(DaemonError::Adapters(
            administration::AdminError::UnsupportedSchema {
                file: administration::ADAPTERS_FILE.to_owned(),
                schema_version: 9,
            },
        ));
        assert_eq!(broken.kind, ErrorKind::AdaptersConfig);
        assert!(broken.message.contains("9"), "{}", broken.message);
        let locked = CommandError::from(DaemonError::Adapters(
            administration::AdminError::Platform(PlatformError::AlreadyRunning {
                path: Path::new("/stato/state.lock").to_path_buf(),
            }),
        ));
        assert_eq!(locked.kind, ErrorKind::StateLocked);
    }
}
