//! Ciò che richiede il daemon fermo (DA4): la lettura e la modifica
//! dell'ascolto del canale del controller e l'azzeramento dell'identità, con
//! le stesse funzioni della libreria di `totum channel enable|disable` e di
//! `totum identity reset --confirm`. Da DA4b anche le voci degli adapter in
//! `adapters.json`, con le stesse funzioni di `totum agents enable|disable`;
//! da N6 le azioni concesse a un telefono, con quella di `totum controllers
//! grants --actions`.
//!
//! Le modifiche avvengono sotto il lock esclusivo della radice di stato, che il
//! daemon residente detiene per tutta la sua vita: [`paused`] lo ferma se
//! risponde, esegue la modifica e, se era in esecuzione, lo riavvia. Una
//! modifica rifiutata lascia tutto com'era; se dopo una modifica scritta è il
//! riavvio a fallire, l'errore lo dice. L'applicazione non crea mai la radice
//! di stato: è il daemon, al primo avvio.
//!
//! Come dalla CLI, l'esecuzione elevata è rifiutata e l'azzeramento richiede la
//! conferma esplicita, che qui è data dal percorso: la webview la chiede
//! all'utente facendogli scrivere `reset` e soltanto poi arriva qui.
//!
//! Le funzioni sono bloccanti — attendono l'arresto e la prontezza — e girano
//! fuori dal thread dell'interfaccia, come le altre sui comandi.

use std::path::PathBuf;
use std::time::Duration;

use serde::Serialize;
use totum_contract::surface_b::ControllerAction;
use totum_daemon::administration::{self, Administration, Confirmation};
use totum_daemon::channel;
use totum_daemon::controller_registry::{self, ControllerState, RegistryError};
use totum_daemon::identity;
use totum_daemon::journal::Journal;
use totum_daemon::platform::{self, SharedRoot, VerifiedRoot};

use super::channel::Presence;
use super::error::DaemonError;
use super::monitor::{self, Monitor};
use super::view::DaemonView;

/// La configurazione dell'ascolto del canale, come la legge `totum channel
/// status`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelConfigView {
    /// L'ascolto è acceso.
    pub enabled: bool,
    /// La porta configurata; `None` finché `channel.json` non c'è.
    pub port: Option<u16>,
}

/// Lo stato dell'ascolto in sola lettura, senza lock e senza creare nulla.
pub fn channel_config() -> Result<ChannelConfigView, DaemonError> {
    let Some(root) = open_state_root()? else {
        return Ok(ChannelConfigView {
            enabled: false,
            port: None,
        });
    };
    let settings = channel::load(&root).map_err(DaemonError::Channel)?;
    Ok(ChannelConfigView {
        enabled: settings.is_some_and(|settings| settings.enabled()),
        port: settings.map(|settings| settings.port()),
    })
}

/// Cambia l'ascolto del canale del controller come `totum channel enable
/// --confirm` e `totum channel disable`: la porta è quella già configurata,
/// oppure quella proposta se il documento non c'è. Al ritorno il daemon è
/// com'era prima — in esecuzione, con l'ascolto nuovo, oppure fermo.
pub fn set_channel(
    monitor: &Monitor,
    binary: impl FnOnce() -> Result<PathBuf, DaemonError>,
    enabled: bool,
) -> Result<DaemonView, DaemonError> {
    paused(monitor, binary, || {
        let shared = lock_root(true)?;
        let existing = channel::load_shared(&shared).map_err(DaemonError::Channel)?;
        let port = existing.map_or(channel::DEFAULT_PORT, |settings| settings.port());
        let settings = channel::Settings::new(enabled, port).map_err(DaemonError::Channel)?;
        channel::save(&shared, &settings).map_err(DaemonError::Channel)?;
        Ok(())
    })
    .map(|(_, view)| view)
}

/// L'esito dell'azzeramento verso la webview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetView {
    /// L'impronta della chiave nuova, in 16 esadecimali.
    pub fingerprint: String,
}

/// Azzera l'identità come `totum identity reset --confirm`: ogni telefono viene
/// scollegato, il journal apre una nuova epoca e la chiave dell'hub è
/// sostituita. Al ritorno il daemon è com'era prima, con l'identità nuova.
pub fn reset_identity(
    monitor: &Monitor,
    binary: impl FnOnce() -> Result<PathBuf, DaemonError>,
) -> Result<ResetView, DaemonError> {
    paused(monitor, binary, || {
        let shared = lock_root(false)?;
        let reset = identity::reset_identity(&shared, true).map_err(DaemonError::Reset)?;
        Ok(ResetView {
            fingerprint: identity::fingerprint_hex(&reset.fingerprint),
        })
    })
    .map(|(value, _)| value)
}

/// Gli adapter abilitati in `adapters.json`, letti senza lock e senza creare
/// nulla: una radice assente è un insieme vuoto.
pub fn adapters_config() -> Result<administration::Adapters, DaemonError> {
    let Some(root) = open_state_root()? else {
        return Ok(administration::Adapters::empty());
    };
    administration::load_adapters(&root).map_err(DaemonError::Adapters)
}

/// Abilita un adapter come `totum agents enable <nome> --confirm` (DA4b): la
/// voce è scritta sotto lock con il daemon fermato, se era in esecuzione, e il
/// daemon è riavviato. La conferma — che ampliare gli adapter richiede — è
/// già stata data dall'utente nella webview. Al ritorno il daemon è com'era
/// prima.
pub fn enable_adapter(
    monitor: &Monitor,
    binary: impl FnOnce() -> Result<PathBuf, DaemonError>,
    name: &str,
    program: &str,
    arguments: &[String],
) -> Result<DaemonView, DaemonError> {
    paused(monitor, binary, || {
        let shared = lock_root(true)?;
        write_adapter(&shared, |admin, journal| {
            admin.enable_adapter(name, program, arguments, Confirmation::Confirmed, journal)
        })
    })
    .map(|(_, view)| view)
}

/// Toglie un adapter come `totum agents disable <nome>` (DA4b): non richiede
/// conferma, perché toglie capacità. Al ritorno il daemon è com'era prima.
pub fn disable_adapter(
    monitor: &Monitor,
    binary: impl FnOnce() -> Result<PathBuf, DaemonError>,
    name: &str,
) -> Result<DaemonView, DaemonError> {
    paused(monitor, binary, || {
        let shared = lock_root(true)?;
        write_adapter(&shared, |admin, journal| {
            admin.disable_adapter(name, journal)
        })
    })
    .map(|(_, view)| view)
}

/// Apre journal e amministrazione sulla radice bloccata e applica la modifica
/// alla voce di un adapter, come fa la CLI.
fn write_adapter(
    shared: &SharedRoot,
    change: impl FnOnce(
        &Administration,
        &mut Journal,
    ) -> Result<administration::AdapterApplied, administration::AdminError>,
) -> Result<(), DaemonError> {
    let (mut journal, _) = Journal::open(shared.clone())
        .map_err(|error| DaemonError::Adapters(administration::AdminError::Journal(error)))?;
    let admin = Administration::open(shared).map_err(DaemonError::Adapters)?;
    let applied = change(&admin, &mut journal).map_err(DaemonError::Adapters)?;
    if applied.durability == Some(administration::Durability::Unknown) {
        eprintln!(
            "totum-desktop: adapters.json: durabilità della voce di directory non confermata"
        );
    }
    Ok(())
}

/// La radice di stato deve esserci, prima di una modifica che ne dipende ma
/// la tocca soltanto alla fine — come installare il plugin di Claude Code
/// prima di scrivere la sua voce. L'applicazione non la crea: è il daemon, al
/// primo avvio.
pub fn require_root() -> Result<(), DaemonError> {
    if open_state_root()?.is_none() {
        return Err(DaemonError::StateAbsent {
            path: state_root()?,
        });
    }
    Ok(())
}

/// I telefoni associati, letti dal registro su disco senza lock e senza
/// creare nulla (DA6): le voci attive che non sono il controller di prova
/// locale. Senza radice di stato non c'è nessuno. È ciò che la disinstallazione
/// conta nel foglio e revoca, e ciò che Diagnostics conta nel report.
pub fn paired_phones() -> Result<Vec<String>, DaemonError> {
    let Some(root) = open_state_root()? else {
        return Ok(Vec::new());
    };
    let registry = administration::load_registry(&root).map_err(DaemonError::Registry)?;
    Ok(registry
        .controllers()
        .iter()
        .filter(|controller| {
            controller.state == totum_daemon::controller_registry::ControllerState::Active
                && !totum_daemon::controller_registry::is_local_test(&controller.id)
        })
        .map(|controller| controller.id.clone())
        .collect())
}

/// Revoca un controller a daemon fermo, come `totum controllers revoke` (DA6):
/// la radice bloccata in esclusiva, journal e amministrazione aperti come per
/// le altre modifiche, e — dal D16 — l'evento `controller.revoked` nel log
/// quando la revoca ha cambiato qualcosa, come la revoca che il residente
/// applica dal canale. Vero quando la voce era attiva.
pub fn revoke_stopped(controller_id: &str) -> Result<bool, DaemonError> {
    let shared = lock_root(true)?;
    let (mut journal, _) = Journal::open(shared.clone())
        .map_err(|error| DaemonError::Registry(administration::AdminError::Journal(error)))?;
    let admin = Administration::open(&shared).map_err(DaemonError::Registry)?;
    let applied = admin
        .revoke(controller_id, &mut journal)
        .map_err(DaemonError::Registry)?;
    if applied.change.changed {
        totum_daemon::diagnostics::events::note_here(
            &shared,
            &totum_daemon::diagnostics::events::Event::ControllerRevoked(controller_id.to_owned()),
        );
    }
    if applied.durability == Some(administration::Durability::Unknown) {
        eprintln!(
            "totum-desktop: controllers.json: durabilità della voce di directory non confermata"
        );
    }
    Ok(applied.change.changed)
}

/// Concede a un telefono un'azione o gliela toglie (N6), come `totum
/// controllers grants --actions`: è l'intero insieme dei grant a essere
/// riscritto, con l'azione aggiunta o tolta e tutto il resto com'era. La
/// modifica è scritta sotto lock con il daemon fermato, se era in esecuzione,
/// e il daemon è riavviato. Concedere è un ampliamento e la conferma esplicita
/// — che la libreria pretenderebbe — è già stata data dall'utente nella
/// webview; togliere è una riduzione e non la chiede. Un telefono che non si
/// può cambiare — `local-test`, dai grant fissi; uno revocato; uno
/// sconosciuto — è rifiutato prima di fermare chiunque, come un'azione già
/// nello stato richiesto, che non cambia nulla. Al ritorno il daemon è com'era
/// prima.
pub fn set_controller_action(
    monitor: &Monitor,
    binary: impl FnOnce() -> Result<PathBuf, DaemonError>,
    controller_id: &str,
    action: ControllerAction,
    allowed: bool,
) -> Result<DaemonView, DaemonError> {
    if controller_action(controller_id, action)? == Some(allowed) {
        return Ok(monitor.current());
    }
    paused(monitor, binary, || {
        let shared = lock_root(true)?;
        let (mut journal, _) = Journal::open(shared.clone())
            .map_err(|error| DaemonError::Registry(administration::AdminError::Journal(error)))?;
        let admin = Administration::open(&shared).map_err(DaemonError::Registry)?;
        let registry = admin.registry().map_err(DaemonError::Registry)?;
        let controller = registry
            .get(controller_id)
            .ok_or_else(|| unknown(controller_id))?;
        let mut grants = controller.grants.clone();
        if allowed {
            grants.actions.insert(action);
        } else {
            grants.actions.remove(&action);
        }
        let confirmation = if allowed {
            Confirmation::Confirmed
        } else {
            Confirmation::Missing
        };
        let applied = admin
            .set_grants(controller_id, grants, confirmation, &mut journal)
            .map_err(DaemonError::Registry)?;
        if applied.durability == Some(administration::Durability::Unknown) {
            eprintln!(
                "totum-desktop: controllers.json: durabilità della voce di directory non confermata"
            );
        }
        Ok(())
    })
    .map(|(_, view)| view)
}

/// Se il telefono ha l'azione, dal registro su disco e senza lock; `None` se
/// non c'è registro. Un telefono che non si può cambiare è rifiutato qui,
/// prima di fermare il daemon.
fn controller_action(
    controller_id: &str,
    action: ControllerAction,
) -> Result<Option<bool>, DaemonError> {
    controller_registry::check_fixed(controller_id).map_err(registry_error)?;
    let Some(root) = open_state_root()? else {
        return Ok(None);
    };
    let registry = administration::load_registry(&root).map_err(DaemonError::Registry)?;
    let controller = registry
        .get(controller_id)
        .ok_or_else(|| unknown(controller_id))?;
    if controller.state == ControllerState::Revoked {
        return Err(registry_error(RegistryError::Revoked {
            id: controller_id.to_owned(),
        }));
    }
    Ok(Some(controller.grants.actions.contains(&action)))
}

/// Un telefono che non c'è nel registro.
fn unknown(controller_id: &str) -> DaemonError {
    registry_error(RegistryError::Unknown {
        id: controller_id.to_owned(),
    })
}

/// Un rifiuto del registro dei controller, nella categoria che la webview
/// conosce.
fn registry_error(error: RegistryError) -> DaemonError {
    DaemonError::Registry(administration::AdminError::Registry(error))
}

/// Ferma il daemon se risponde, esegue la modifica sotto lock e, se era in
/// esecuzione, lo riavvia: è lo schema di DA4, che da N6 riusa anche la pagina
/// Projects ([`crate::projects`]). Il binario si cerca prima di fermare: senza,
/// il daemon non si fermerebbe per non ripartire. Se dopo una modifica scritta
/// il riavvio fallisce, l'errore è quello — la modifica c'è, il daemon no; se
/// falliscono entrambi, vale il rifiuto con il riavvio nel dettaglio.
pub(crate) fn paused<T>(
    monitor: &Monitor,
    binary: impl FnOnce() -> Result<PathBuf, DaemonError>,
    change: impl FnOnce() -> Result<T, DaemonError>,
) -> Result<(T, DaemonView), DaemonError> {
    if !matches!(super::channel::presence(), Presence::Running(_)) {
        let value = change()?;
        return Ok((value, monitor.current()));
    }
    let binary = binary()?;
    monitor::stop(monitor)?;
    let changed = change();
    if let Err(restart) = monitor::start(monitor, &binary) {
        return Err(match changed {
            Ok(_) => DaemonError::RestartFailed(restart.to_string()),
            Err(refused) => DaemonError::Refused {
                refusal: Box::new(refused),
                restart: restart.to_string(),
            },
        });
    }
    let value = changed?;
    Ok((value, monitor.current()))
}

/// La radice di stato verificata e bloccata in esclusiva, senza crearla. Come
/// dalla CLI, l'esecuzione elevata è rifiutata e, con `initialized`, identità e
/// registro devono essere già inizializzati: la configurazione del canale non
/// si scrive su uno stato mai avviato.
pub(crate) fn lock_root(initialized: bool) -> Result<SharedRoot, DaemonError> {
    if platform::is_elevated().map_err(DaemonError::Platform)? {
        return Err(DaemonError::Elevated);
    }
    let Some(root) = open_state_root()? else {
        return Err(DaemonError::StateAbsent {
            path: state_root()?,
        });
    };
    if initialized {
        identity::classify(&root)
            .and_then(|classification| classification.require_initial())
            .map_err(|error| DaemonError::Uninitialized(error.to_string()))?;
    }
    let locked = lock_with_patience(root)?;
    Ok(locked.share())
}

/// Quanto aspettare il lock lasciato da un daemon appena fermato: l'arresto
/// ordinato (D15) chiude il canale amministrativo prima di aver chiuso log e
/// journal e rilasciato il lock, ed ha al più 10 secondi per farlo.
pub(crate) const LOCK_PATIENCE: Duration = Duration::from_secs(10);

/// Prende il lock esclusivo, riprovando finché un daemon che si sta fermando
/// lo tiene ancora. Un daemon che resta acceso oltre la pazienza dà
/// `AlreadyRunning`, come prima.
fn lock_with_patience(root: VerifiedRoot) -> Result<platform::LockedRoot, DaemonError> {
    let deadline = std::time::Instant::now() + LOCK_PATIENCE;
    let mut root = root;
    loop {
        match platform::lock(root) {
            Ok(locked) => return Ok(locked),
            Err(platform::PlatformError::AlreadyRunning { .. })
                if std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(50));
                root = open_state_root()?.ok_or_else(|| DaemonError::StateAbsent {
                    path: platform::state_root().unwrap_or_default(),
                })?;
            }
            Err(error) => return Err(DaemonError::Platform(error)),
        }
    }
}

/// Il percorso nominale della radice di stato dell'account, risolto come fa il
/// daemon.
pub fn state_root() -> Result<PathBuf, DaemonError> {
    platform::state_root().map_err(DaemonError::Platform)
}

/// La radice di stato, se c'è: verificata e ancorata, in sola lettura, senza
/// crearla. Un errore della piattaforma — una protezione che non si verifica,
/// il percorso oltre il limite — è rifiutato.
pub fn open_state_root() -> Result<Option<VerifiedRoot>, DaemonError> {
    let nominal = state_root()?;
    platform::open_root_readonly(&nominal).map_err(DaemonError::Platform)
}

// Nessuna prova qui: la radice di stato nasce da `HOME` dell'account che
// esegue le prove, e una prova unitaria toccherebbe il profilo reale. I flussi
// sono provati con un daemon vero su una radice temporanea in
// `tests/channel_flow.rs`.
