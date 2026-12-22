//! La disinstallazione (DA6): un solo percorso, in passi, che toglie Totum
//! da questo account senza toccare altro.
//!
//! La sequenza è del processo Rust e attorno a un'astrazione dei passi
//! ([`Actions`]): [`run`] decide quali passi fare — quelli scelti nel foglio,
//! e «ferma il daemon» e «togli l'avvio al login» sempre —, li esegue in
//! ordine, annuncia ogni cambio di stato a chi mostra l'avanzamento e si
//! ferma al primo che fallisce. «Try again» riparte da quel passo: ogni passo
//! è ripetibile, e quelli già fatti non si rifanno. La produzione passa
//! [`Removal`], le funzioni vere; le prove passano passi finti.
//!
//! L'ordine — i telefoni, il daemon fermo, gli agenti, l'avvio al login,
//! l'identità e i log, le preferenze — è spiegato in `docs/desktop.md`: i
//! telefoni hanno un percorso a daemon acceso, quello di D14, e scollegare un
//! agente esige il lock, cioè il daemon fermo. La disinstallazione non
//! riavvia mai il daemon.
//!
//! La cartella di stato del daemon non si cancella per intera: si toglie
//! soltanto ciò che le funzioni della libreria sanno togliere, perché la
//! radice può contenere file che l'applicazione non conosce.
//!
//! Da DA7f la stessa sequenza ha una forma da riga di comando,
//! `<eseguibile dell'applicazione> --uninstall`, letta in `main` prima di
//! avviare Tauri: nessuna finestra, nessuna istanza singola, nessuna icona
//! nella barra, e gira anche mentre l'applicazione è aperta. La chiamano il
//! disinstallatore di Windows, prima di togliere i file, e lo `prerm` del
//! pacchetto Debian, per l'utente del desktop. [`command_line`] decide che
//! cosa fare della riga di comando, [`perform`] esegue i passi con le scelte
//! predefinite del foglio e ne scrive una riga per passo sullo standard
//! error — l'errore tecnico senza percorsi ([`without_paths`]) — e
//! [`directories`] trova senza Tauri le cartelle dell'applicazione, con le
//! stesse regole con cui le trova lui.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::agents::{self, Agent, Places};
use crate::autostart::{self, PartView};
use crate::daemon::{self, Binary, CommandError, DaemonError, Monitor, Presence};

/// Evento alla finestra Connections: aprire il foglio della disinstallazione.
pub const REQUEST_EVENT: &str = "uninstall-requested";

/// Evento con lo stato di un passo, appena cambia.
pub const PROGRESS_EVENT: &str = "uninstall-progress";

/// Un passo della disinstallazione, nell'ordine in cui avviene.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UninstallStep {
    /// Revocare i telefoni associati.
    Phones,
    /// Fermare il daemon.
    Stop,
    /// Scollegare gli agenti: il plugin di Claude Code, le voci di
    /// `adapters.json` e la cartella locale del marketplace.
    Hooks,
    /// Togliere l'avvio al login del daemon e dell'applicazione.
    Login,
    /// Azzerare l'identità, che sostituisce registro e chiave e cancella i
    /// log.
    Identity,
    /// Togliere `settings.json`.
    Settings,
}

impl UninstallStep {
    pub const ALL: [UninstallStep; 6] = [
        UninstallStep::Phones,
        UninstallStep::Stop,
        UninstallStep::Hooks,
        UninstallStep::Login,
        UninstallStep::Identity,
        UninstallStep::Settings,
    ];

    /// Vero per i passi che la disinstallazione fa sempre, scelta o no: sono
    /// «Stop Totum and remove it from login».
    pub fn always(self) -> bool {
        matches!(self, Self::Stop | Self::Login)
    }
}

/// Ciò che l'utente ha spuntato nel foglio.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Choices {
    pub unpair_phones: bool,
    pub remove_hooks: bool,
    pub delete_identity: bool,
    pub keep_settings: bool,
}

/// Tutto spuntato, come nel foglio; tenerle è l'unica scelta in più.
impl Default for Choices {
    fn default() -> Self {
        Self {
            unpair_phones: true,
            remove_hooks: true,
            delete_identity: true,
            keep_settings: false,
        }
    }
}

impl Choices {
    /// I passi da fare, nell'ordine in cui avvengono: quelli scelti e, sempre,
    /// fermare il daemon e togliere l'avvio al login.
    pub fn steps(self) -> Vec<UninstallStep> {
        let mut steps = Vec::new();
        if self.unpair_phones {
            steps.push(UninstallStep::Phones);
        }
        steps.push(UninstallStep::Stop);
        if self.remove_hooks {
            steps.push(UninstallStep::Hooks);
        }
        steps.push(UninstallStep::Login);
        if self.delete_identity {
            steps.push(UninstallStep::Identity);
        }
        if !self.keep_settings {
            steps.push(UninstallStep::Settings);
        }
        steps
    }
}

/// Lo stato di un passo nell'avanzamento.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum StepState {
    /// Non ancora cominciato.
    Pending,
    Running,
    Done,
    Failed,
}

/// Lo stato di un passo, con ciò che il passo ha prodotto: quanti telefoni
/// sono stati scollegati, oppure l'errore che lo ha fermato.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepProgress {
    pub step: UninstallStep,
    pub state: StepState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<CommandError>,
}

/// L'avanzamento della disinstallazione: i passi selezionati, nell'ordine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub steps: Vec<StepProgress>,
    /// Vero quando ogni passo selezionato è concluso.
    pub finished: bool,
}

impl Progress {
    /// I passi selezionati, prima di cominciare: tutti in attesa.
    pub fn planned(choices: Choices) -> Self {
        Self {
            steps: choices
                .steps()
                .into_iter()
                .map(|step| StepProgress {
                    step,
                    state: StepState::Pending,
                    count: None,
                    error: None,
                })
                .collect(),
            finished: false,
        }
    }

    /// Il passo che ha fermato la disinstallazione, se c'è.
    pub fn failed(&self) -> Option<&StepProgress> {
        self.steps
            .iter()
            .find(|entry| entry.state == StepState::Failed)
    }
}

/// Come si tolgono i file del programma, e lo dice la schermata finale: su
/// macOS trascinando il pacchetto nel Cestino, altrove col disinstallatore del
/// pacchetto (DA7) — l'installer di Windows, il pacchetto Debian — oppure, per
/// l'AppImage, cancellando il file (DA7f).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ProgramRemoval {
    Trash,
    /// L'installer di Windows: «Apps › Installed apps» avvia il suo
    /// disinstallatore, che chiama la forma da riga di comando.
    Uninstaller,
    /// Il pacchetto Debian `totum`: `sudo apt remove totum`.
    Package,
    /// L'AppImage non ha disinstallatore: si cancella il file.
    AppImage,
}

/// Ciò che il foglio mostra prima di cominciare.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    /// I telefoni associati; `None` se il registro non si è potuto leggere.
    pub phones: Option<u64>,
    pub program_removal: ProgramRemoval,
}

impl Plan {
    /// Il piano per questo computer: i telefoni dal registro su disco, senza
    /// lock e senza creare nulla.
    pub fn read() -> Self {
        Self {
            phones: daemon::paired_phones()
                .ok()
                .map(|phones| u64::try_from(phones.len()).unwrap_or(u64::MAX)),
            program_removal: program_removal(),
        }
    }
}

/// Come si tolgono i file del programma su questo sistema.
pub fn program_removal() -> ProgramRemoval {
    let system = system();
    if system != System::Linux {
        return removal_of(system, false, false);
    }
    removal_of(system, installed_package(), app_image())
}

/// Il sistema, per le decisioni che dipendono da lui e si vogliono provare su
/// ogni sistema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum System {
    MacOs,
    Windows,
    Linux,
}

fn system() -> System {
    if cfg!(target_os = "macos") {
        System::MacOs
    } else if cfg!(windows) {
        System::Windows
    } else {
        System::Linux
    }
}

/// L'ultimo passo del programma su un sistema: su macOS il Cestino e su
/// Windows il disinstallatore dell'installer, sempre; su Linux l'AppImage se
/// l'eseguibile gira in una — non ha disinstallatore — e altrimenti il
/// pacchetto Debian se l'applicazione è installata, cioè il daemon le sta
/// accanto come lo mettono i pacchetti di DA7a. Fuori da un pacchetto, come in
/// sviluppo, resta la frase generica.
pub fn removal_of(system: System, installed: bool, app_image: bool) -> ProgramRemoval {
    match system {
        System::MacOs => ProgramRemoval::Trash,
        System::Windows => ProgramRemoval::Uninstaller,
        System::Linux if app_image => ProgramRemoval::AppImage,
        System::Linux if installed => ProgramRemoval::Package,
        System::Linux => ProgramRemoval::Uninstaller,
    }
}

/// L'eseguibile è in un pacchetto installato: il daemon gli sta accanto
/// ([`crate::location`]).
fn installed_package() -> bool {
    matches!(
        crate::location::current(None),
        crate::location::Location::Installed
    )
}

/// L'eseguibile gira dentro un'AppImage: il suo runtime mette nell'ambiente
/// `APPIMAGE`, il percorso dell'immagine, e montandola esegue l'applicazione
/// da una cartella `.mount_…` della cartella temporanea.
pub(crate) fn app_image() -> bool {
    if std::env::var_os("APPIMAGE").is_some_and(|value| !value.is_empty()) {
        return true;
    }
    std::env::current_exe().is_ok_and(|executable| {
        executable.components().any(|component| {
            component
                .as_os_str()
                .to_str()
                .is_some_and(|name| name.starts_with(".mount_"))
        })
    })
}

/// Ciò che la disinstallazione fa, un metodo per passo. Ogni passo è
/// ripetibile: ciò che mancava si fa, ciò che c'era già non si tocca due
/// volte — così «Try again» riparte dal passo fallito senza disfare nulla.
pub trait Actions {
    /// Scollega i telefoni associati; restituisce quanti erano.
    fn unpair_phones(&mut self) -> Result<u64, DaemonError>;
    fn stop_daemon(&mut self) -> Result<(), DaemonError>;
    fn remove_hooks(&mut self) -> Result<(), DaemonError>;
    fn remove_login_item(&mut self) -> Result<(), DaemonError>;
    fn delete_identity(&mut self) -> Result<(), DaemonError>;
    fn remove_settings(&mut self) -> Result<(), DaemonError>;
}

impl UninstallStep {
    fn run(self, actions: &mut dyn Actions) -> Result<Option<u64>, DaemonError> {
        match self {
            Self::Phones => actions.unpair_phones().map(Some),
            Self::Stop => actions.stop_daemon().map(|_| None),
            Self::Hooks => actions.remove_hooks().map(|_| None),
            Self::Login => actions.remove_login_item().map(|_| None),
            Self::Identity => actions.delete_identity().map(|_| None),
            Self::Settings => actions.remove_settings().map(|_| None),
        }
    }
}

/// Esegue la disinstallazione e restituisce l'avanzamento.
///
/// Si parte da `from` — il passo da cui riprendere, dopo un fallimento — o
/// dal primo passo selezionato: quelli che lo precedono sono già fatti e non
/// si rifanno. Ogni cambio di stato di un passo è annunciato a `announce`
/// appena avviene, così chi mostra l'avanzamento lo vede mentre accade; al
/// primo passo che fallisce ci si ferma, e i passi seguenti restano in attesa.
pub fn run(
    choices: Choices,
    from: Option<UninstallStep>,
    actions: &mut dyn Actions,
    mut announce: impl FnMut(&StepProgress),
) -> Progress {
    let mut progress = Progress::planned(choices);
    // Un passo da cui riprendere che non è selezionato vale il primo passo
    // selezionato che lo segue, nell'ordine.
    let start = from.map_or(0, |from| {
        progress
            .steps
            .iter()
            .position(|entry| entry.step >= from)
            .unwrap_or(progress.steps.len())
    });
    // Quelli che precedono il passo da cui si riprende sono già fatti.
    for done in progress.steps.iter_mut().take(start) {
        done.state = StepState::Done;
    }
    for entry in progress.steps.iter_mut().skip(start) {
        entry.state = StepState::Running;
        announce(entry);
        let step = entry.step;
        match step.run(actions) {
            Ok(count) => {
                entry.state = StepState::Done;
                entry.count = count;
                announce(entry);
            }
            Err(error) => {
                entry.state = StepState::Failed;
                entry.error = Some(CommandError::from(error));
                announce(entry);
                break;
            }
        }
    }
    progress.finished = progress
        .steps
        .iter()
        .all(|entry| entry.state == StepState::Done);
    progress
}

/// Le azioni vere, sul monitor e sui percorsi di questa esecuzione. Pubblico
/// per le prove di flusso, che lo costruiscono come il comando.
pub struct Removal<'a> {
    pub monitor: &'a Monitor,
    pub places: &'a Places,
    pub binary: &'a Binary,
    /// `settings.json` dell'applicazione.
    pub settings: &'a Path,
}

impl Actions for Removal<'_> {
    /// I telefoni associati, letti dal registro: a daemon acceso sono revocati
    /// dal canale, con effetto immediato sulle connessioni (D14); se non
    /// risponde, sul registro sotto lock come `totum controllers revoke`. Il
    /// controller di prova locale non è un telefono.
    fn unpair_phones(&mut self) -> Result<u64, DaemonError> {
        let phones = daemon::paired_phones()?;
        if phones.is_empty() {
            return Ok(0);
        }
        let count = u64::try_from(phones.len()).unwrap_or(u64::MAX);
        if matches!(daemon::presence(), Presence::Running(_)) {
            for id in &phones {
                daemon::revoke(id)?;
            }
        } else {
            for id in &phones {
                daemon::revoke_stopped(id)?;
            }
        }
        Ok(count)
    }

    fn stop_daemon(&mut self) -> Result<(), DaemonError> {
        daemon::stop(self.monitor).map(|_| ())
    }

    /// Gli agenti collegati, con il percorso di scollegamento di DA4b — a
    /// daemon fermo, senza riavvio — e la cartella locale del marketplace.
    /// Dove un agente non ha il suo adapter (Claude Code su Windows) Totum non
    /// gli ha mai messo le mani addosso: resta da toglierne la sola voce.
    fn remove_hooks(&mut self) -> Result<(), DaemonError> {
        let configured = daemon::adapters_config()?;
        for agent in Agent::ALL {
            if configured.get(agent.adapter_name()).is_some() {
                if agent.support() == agents::Support::Supported {
                    agents::disconnect(self.monitor, self.places, agent, || (self.binary)())?;
                } else {
                    daemon::disable_adapter(
                        self.monitor,
                        || (self.binary)(),
                        agent.adapter_name(),
                    )?;
                }
            }
        }
        // Verificato: nessuna voce di Totum resta nel documento.
        let after = daemon::adapters_config()?;
        if Agent::ALL
            .iter()
            .any(|agent| after.get(agent.adapter_name()).is_some())
        {
            return Err(DaemonError::Uninstall(
                "an agent is still enabled in adapters.json".to_owned(),
            ));
        }
        agents::remove_marketplace(self.places.data.as_deref()).map_err(DaemonError::Uninstall)
    }

    /// Le due registrazioni dell'avvio al login (DA5): toglierle è idempotente
    /// e non ferma il daemon — che qui è già fermo dal passo prima. Se pure
    /// rispondesse — su macOS in pacchetto togliere l'agente lo terminerebbe
    /// (DA7e) — è fermato in modo ordinato, dallo stesso monitor.
    fn remove_login_item(&mut self) -> Result<(), DaemonError> {
        let current = autostart::Autostart::current(daemon::daemon_binary)?;
        let binary = daemon::daemon_binary;
        let mut daemon = autostart::ProcessDaemon {
            monitor: self.monitor,
            binary: &binary,
        };
        current
            .set(false, &mut daemon)
            .map_err(DaemonError::Autostart)?;
        let status = current.status();
        // Una registrazione di una versione precedente (DA7e) va via come le
        // altre: avvia davvero il daemon all'accesso.
        let left = |part: &PartView| {
            matches!(
                part,
                PartView::Registered
                    | PartView::RequiresApproval
                    | PartView::Incompatible { .. }
                    | PartView::Legacy { .. }
                    | PartView::Failed { .. }
            )
        };
        if left(&status.daemon) || left(&status.app) {
            return Err(DaemonError::Uninstall(
                "a login item of Totum is still registered".to_owned(),
            ));
        }
        Ok(())
    }

    /// L'azzeramento dell'identità di D11, che sostituisce registro e chiave e
    /// cancella i log. Un'identità mai inizializzata non ha nulla da azzerare:
    /// restano da togliere i soli log. Senza radice di stato non c'è nulla.
    fn delete_identity(&mut self) -> Result<(), DaemonError> {
        if daemon::open_state_root()?.is_none() {
            return Ok(());
        }
        let shared = daemon::offline::lock_root(false)?;
        match totum_daemon::identity::reset_identity(&shared, true) {
            Ok(_) => Ok(()),
            Err(totum_daemon::identity::ResetError::NotInitialized) => {
                let Some(root) = daemon::open_state_root()? else {
                    return Ok(());
                };
                totum_daemon::diagnostics::erase(&root)
                    .map(|_| ())
                    .map_err(|error| {
                        DaemonError::Reset(totum_daemon::identity::ResetError::Diagnostics(error))
                    })
            }
            Err(error) => Err(DaemonError::Reset(error)),
        }
    }

    fn remove_settings(&mut self) -> Result<(), DaemonError> {
        remove_settings(self.settings)
    }
}

/// Toglie `settings.json`, se c'è: l'applicazione ancora aperta continua con
/// le preferenze che ha in memoria e non lo riscrive.
pub(crate) fn remove_settings(settings: &Path) -> Result<(), DaemonError> {
    match std::fs::remove_file(settings) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(DaemonError::Uninstall(crate::io_detail(&error))),
    }
}

// La forma da riga di comando (DA7f).

/// L'argomento che disinstalla, da solo.
pub const UNINSTALL_FLAG: &str = "--uninstall";

/// L'uso dell'eseguibile, scritto sullo standard error quando la riga di
/// comando non è quella.
const USAGE: &str = "Uso: totum-desktop [--uninstall]

  (senza argomenti)  avvia l'applicazione
  --uninstall        toglie Totum da questo account con la sequenza del foglio
                     dell'applicazione e tutte le scelte spuntate: scollega i
                     telefoni, ferma il daemon, scollega gli agenti, toglie
                     l'avvio al login, azzera identità e log, cancella le
                     preferenze. Scrive una riga per passo sullo standard error
                     ed esce con 0 se ogni passo è concluso, 1 se uno è fallito.";

/// Ciò che la riga di comando chiede, letta da [`parse`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandLine {
    /// Nessun argomento: l'applicazione parte.
    Run,
    /// `--uninstall`, da solo.
    Uninstall,
    /// Qualunque altra riga di comando: uso scorretto, con gli argomenti come
    /// sono stati scritti.
    Usage(String),
}

/// Che cosa dice la riga di comando: nessun argomento avvia l'applicazione,
/// `--uninstall` da solo disinstalla e ogni altra forma è uso scorretto —
/// anche `--uninstall` con qualcosa accanto, perché le scelte si fanno nel
/// foglio dell'applicazione e una riga di comando sbagliata non deve fare
/// qualcosa di diverso da ciò che si era scritto.
pub fn parse<I, A>(args: I) -> CommandLine
where
    I: IntoIterator<Item = A>,
    A: AsRef<OsStr>,
{
    let args: Vec<OsString> = args
        .into_iter()
        .map(|arg| arg.as_ref().to_owned())
        .collect();
    match args.as_slice() {
        [] => CommandLine::Run,
        [flag] if flag == UNINSTALL_FLAG => CommandLine::Uninstall,
        _ => CommandLine::Usage(
            args.iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(" "),
        ),
    }
}

/// Ciò che `main` fa della riga di comando: `None` e l'applicazione parte;
/// altrimenti il codice con cui uscire — 0 quando ogni passo è concluso, 1
/// quando uno è fallito, 2 per l'uso scorretto — dopo aver scritto lo standard
/// error. Si legge prima di avviare Tauri: nessuna finestra, nessuna istanza
/// singola, nessuna icona nella barra.
pub fn command_line<I, A>(args: I) -> Option<u8>
where
    I: IntoIterator<Item = A>,
    A: AsRef<OsStr>,
{
    match parse(args) {
        CommandLine::Run => None,
        CommandLine::Uninstall => Some(uninstall()),
        CommandLine::Usage(rejected) => {
            eprintln!("totum-desktop: argomenti non supportati: {rejected}");
            eprintln!("{USAGE}");
            Some(2)
        }
    }
}

/// La disinstallazione di questo account con le azioni vere. Le cartelle
/// sono quelle del processo, come le trova il comando `uninstall_run`: una
/// che non si trova ferma tutto prima di cominciare, ed è un passo fallito.
pub fn uninstall() -> u8 {
    let context = match context() {
        Ok(context) => context,
        Err(error) => {
            eprintln!(
                "uninstall: not started: {}",
                describe(&CommandError::from(error), &[])
            );
            return 1;
        }
    };
    let known: Vec<(&str, &Path)> = context
        .paths
        .iter()
        .map(|(label, path)| (*label, path.as_path()))
        .collect();
    let monitor = Monitor::new(Box::new(|_, _| {}));
    let binary = daemon::daemon_binary;
    let mut removal = Removal {
        monitor: &monitor,
        places: &context.places,
        binary: &binary,
        settings: &context.settings,
    };
    perform(&mut removal, &known, |line| eprintln!("{line}"))
}

/// Le cartelle e i percorsi di questa esecuzione.
struct Context {
    places: Places,
    /// `settings.json` dell'applicazione.
    settings: PathBuf,
    /// I percorsi che l'account conosce e un errore tecnico non nomina: la
    /// loro etichetta, e il percorso.
    paths: Vec<(&'static str, PathBuf)>,
}

fn context() -> Result<Context, DaemonError> {
    let home = std::env::home_dir().ok_or_else(home_unreadable)?;
    let directories = directories(
        system(),
        &Environment {
            home: Some(&home),
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME").as_deref(),
            xdg_data_home: std::env::var_os("XDG_DATA_HOME").as_deref(),
            appdata: std::env::var_os("APPDATA").as_deref(),
        },
    )?;
    let state_root = daemon::state_root()?;
    let places = Places::environment(
        home.clone(),
        Some(directories.data.clone()),
        state_root.clone(),
    );
    let settings = directories.config.join(crate::settings::FILE);
    let mut paths = vec![
        ("<home>", home),
        ("<config>", directories.config),
        ("<data>", directories.data),
        ("<state>", state_root),
    ];
    if let Some(program) = &places.executable_directory {
        paths.push(("<program>", program.clone()));
    }
    paths.push(("<temp>", std::env::temp_dir()));
    Ok(Context {
        places,
        settings,
        paths,
    })
}

/// Esegue la disinstallazione come la forma da riga di comando (DA7f): le
/// scelte predefinite del foglio, dal primo passo, e una riga per passo a
/// `out` — [`line`] — appena il passo è concluso o fallito; i passi che
/// aspettano il loro turno non scrivono nulla. Restituisce il codice d'uscita:
/// 0 se ogni passo è concluso, 1 se uno è fallito — ci si ferma lì, come nel
/// foglio. `known` sono i percorsi che un errore tecnico non nomina.
pub fn perform(
    actions: &mut dyn Actions,
    known: &[(&str, &Path)],
    mut out: impl FnMut(&str),
) -> u8 {
    let progress = run(Choices::default(), None, actions, |entry| {
        if entry.state != StepState::Running {
            out(&line(entry, known));
        }
    });
    u8::from(!progress.finished)
}

/// La riga di un passo sullo standard error: `uninstall: <passo>: <esito>`,
/// con il passo come lo serializza [`UninstallStep`] — `phones`, `stop`,
/// `hooks`, `login`, `identity`, `settings` —, `done` — col conteggio quando
/// il passo ne ha uno — e, se fallisce, l'errore tecnico senza percorsi.
pub fn line(entry: &StepProgress, known: &[(&str, &Path)]) -> String {
    let step = wire(&entry.step);
    match entry.state {
        StepState::Done => match entry.count {
            Some(count) if count > 0 => format!("uninstall: {step}: done ({count})"),
            _ => format!("uninstall: {step}: done"),
        },
        StepState::Failed => format!(
            "uninstall: {step}: failed: {}",
            entry
                .error
                .as_ref()
                .map(|error| describe(error, known))
                .unwrap_or_default()
        ),
        other => format!("uninstall: {step}: {}", wire(&other)),
    }
}

/// L'errore di un passo: la categoria, il passo del collegamento quando
/// c'è, e il dettaglio tecnico senza percorsi.
pub(crate) fn describe(error: &CommandError, known: &[(&str, &Path)]) -> String {
    let step = error
        .step
        .map(|step| format!(" ({})", wire(&step)))
        .unwrap_or_default();
    let message = without_paths(&error.message, known);
    if message.is_empty() {
        format!("{}{step}", wire(&error.kind))
    } else {
        format!("{}{step}: {message}", wire(&error.kind))
    }
}

/// Il nome sul filo di un valore serializzabile.
fn wire<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "?".to_owned())
}

/// Il dettaglio tecnico di un errore senza i percorsi: quelli che l'account
/// conosce diventano la loro etichetta — `<home>`, `<state>`, … — e ogni
/// parola che ancora contiene un separatore di percorso, `/` o `\`, si perde
/// in `…`: un percorso che l'account non conosceva, una chiave del registro,
/// o ciò che resta di un percorso con degli spazi. Parole consecutive
/// perdute diventano un `…` solo.
pub(crate) fn without_paths(message: &str, known: &[(&str, &Path)]) -> String {
    let mut text = message.to_owned();
    let mut roots: Vec<(&str, String)> = known
        .iter()
        .map(|(label, path)| (*label, path.display().to_string()))
        .filter(|(_, root)| root.chars().count() >= 4)
        .collect();
    roots.sort_by_key(|(_, root)| std::cmp::Reverse(root.len()));
    for (label, root) in roots {
        if text.contains(&root) {
            text = text.replace(&root, label);
        }
    }
    let mut words: Vec<&str> = Vec::new();
    for word in text.split_whitespace() {
        if word.contains(['/', '\\']) {
            if words.last() != Some(&"…") {
                words.push("…");
            }
        } else {
            words.push(word);
        }
    }
    words.join(" ")
}

/// Da dove si compongono le cartelle dell'applicazione senza Tauri: la casa
/// dell'account e le variabili d'ambiente da cui dipendono.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Environment<'a> {
    pub home: Option<&'a Path>,
    /// `XDG_CONFIG_HOME`, su Linux.
    pub xdg_config_home: Option<&'a OsStr>,
    /// `XDG_DATA_HOME`, su Linux.
    pub xdg_data_home: Option<&'a OsStr>,
    /// `APPDATA`, su Windows.
    pub appdata: Option<&'a OsStr>,
}

/// Le due cartelle dell'applicazione: `config` è quella di `settings.json`
/// (`app_config_dir` di Tauri) e `data` quella del marketplace locale di
/// Claude Code (`app_data_dir`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Directories {
    pub config: PathBuf,
    pub data: PathBuf,
}

/// Le cartelle dell'applicazione su un sistema, con le regole con cui le
/// trova Tauri — la libreria `dirs` che sta sotto `app.path()` —, così la
/// forma da riga di comando usa le stesse senza avviarlo. Su macOS
/// `~/Library/Application Support/<identificatore>` per entrambe; su Linux
/// `$XDG_CONFIG_HOME` o `~/.config` e `$XDG_DATA_HOME` o `~/.local/share`, e
/// una variabile XDG conta soltanto se non è vuota ed è un percorso assoluto;
/// su Windows `%APPDATA%` per entrambe — la variabile d'ambiente, che è il
/// ripiego di `dirs` alla cartella nota «AppData roaming», dove coincide.
pub fn directories(
    system: System,
    environment: &Environment<'_>,
) -> Result<Directories, DaemonError> {
    let home = environment.home.ok_or_else(home_unreadable)?;
    let support = home.join("Library/Application Support");
    let (config, data) = match system {
        System::MacOs => (support.clone(), support),
        System::Windows => {
            let roaming = PathBuf::from(
                environment
                    .appdata
                    .ok_or_else(|| unreadable("the APPDATA folder of the account"))?,
            );
            (roaming.clone(), roaming)
        }
        System::Linux => (
            xdg_folder(environment.xdg_config_home, home, ".config"),
            xdg_folder(environment.xdg_data_home, home, ".local/share"),
        ),
    };
    Ok(Directories {
        config: config.join(crate::IDENTIFIER),
        data: data.join(crate::IDENTIFIER),
    })
}

/// Una cartella di freedesktop.org: la variabile se c'è, non è vuota ed è
/// assoluta, altrimenti sotto la casa — anche una variabile relativa vale
/// come assente, come per `dirs`.
fn xdg_folder(value: Option<&OsStr>, home: &Path, fallback: &str) -> PathBuf {
    value
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(fallback))
}

fn unreadable(detail: &str) -> DaemonError {
    DaemonError::internal(format!("{detail} is not readable"))
}

fn home_unreadable() -> DaemonError {
    unreadable("the home folder of the account")
}

/// Dal menu dell'icona: la finestra Connections sulle impostazioni, con il
/// foglio della disinstallazione aperto. Il foglio lo apre la webview, che ne
/// legge il piano: qui si arriva soltanto quando la finestra è visibile.
pub fn open<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> tauri::Result<()> {
    use tauri::Emitter;

    crate::connections::show_page(app, crate::connections::Page::Settings)?;
    crate::connections::find(app)?.emit(REQUEST_EVENT, ())
}

/// «Show in Finder»: rivela il pacchetto dell'applicazione in Finder. Su
/// macOS soltanto; altrove non c'è nulla da rivelare e non accade nulla.
pub fn reveal() -> Result<(), DaemonError> {
    #[cfg(target_os = "macos")]
    {
        let revealed = std::env::current_exe()
            .ok()
            .and_then(|executable| bundle_of(&executable))
            .unwrap_or_else(|| PathBuf::from("/Applications"));
        let status = std::process::Command::new("open")
            .arg("-R")
            .arg(&revealed)
            .status();
        match status {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(DaemonError::Uninstall(format!(
                "open -R: {}",
                status
                    .code()
                    .map_or("signal".to_owned(), |code| code.to_string())
            ))),
            Err(error) => Err(DaemonError::Uninstall(crate::io_detail(&error))),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(())
    }
}

/// Il pacchetto `.app` che contiene l'eseguibile, se c'è.
#[cfg(target_os = "macos")]
fn bundle_of(executable: &Path) -> Option<PathBuf> {
    executable.ancestors().find_map(|ancestor| {
        ancestor
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| name.ends_with(".app") && name.len() > 4)
            .map(|_| ancestor.to_path_buf())
    })
}

#[cfg(test)]
mod tests;
