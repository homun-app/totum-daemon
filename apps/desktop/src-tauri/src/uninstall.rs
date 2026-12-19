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
//! La cartella di stato del daemon non si cancella per intero: si toglie
//! soltanto ciò che le funzioni della libreria sanno togliere, perché la
//! radice può contenere file che l'applicazione non conosce.

use std::io;
use std::path::Path;
#[cfg(target_os = "macos")]
use std::path::PathBuf;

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
/// pacchetto (DA7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ProgramRemoval {
    Trash,
    Uninstaller,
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
    if cfg!(target_os = "macos") {
        ProgramRemoval::Trash
    } else {
        ProgramRemoval::Uninstaller
    }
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
