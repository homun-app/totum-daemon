//! Ciò che richiede il daemon fermo (DA4): la lettura e la modifica
//! dell'ascolto del canale del controller e l'azzeramento dell'identità, con
//! le stesse funzioni della libreria di `totum channel enable|disable` e di
//! `totum identity reset --confirm`.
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

use serde::Serialize;
use totum_daemon::channel;
use totum_daemon::identity;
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
    let Some(root) = root()? else {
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

/// Ferma il daemon se risponde, esegue la modifica sotto lock e, se era in
/// esecuzione, lo riavvia. Il binario si cerca prima di fermare: senza, il
/// daemon non si fermerebbe per non ripartire. Se dopo una modifica scritta il
/// riavvio fallisce, l'errore è quello — la modifica c'è, il daemon no; se
/// falliscono entrambi, vale il rifiuto con il riavvio nel dettaglio.
fn paused<T>(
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
fn lock_root(initialized: bool) -> Result<SharedRoot, DaemonError> {
    if platform::is_elevated().map_err(DaemonError::Platform)? {
        return Err(DaemonError::Elevated);
    }
    let Some(root) = root()? else {
        return Err(DaemonError::StateAbsent {
            path: platform::state_root().map_err(DaemonError::Platform)?,
        });
    };
    if initialized {
        identity::classify(&root)
            .and_then(|classification| classification.require_initial())
            .map_err(|error| DaemonError::Uninitialized(error.to_string()))?;
    }
    let locked = platform::lock(root).map_err(DaemonError::Platform)?;
    Ok(locked.share())
}

/// La radice di stato, se c'è.
fn root() -> Result<Option<VerifiedRoot>, DaemonError> {
    let nominal = platform::state_root().map_err(DaemonError::Platform)?;
    platform::open_root_readonly(&nominal).map_err(DaemonError::Platform)
}

// Nessuna prova qui: la radice di stato nasce da `HOME` dell'account che
// esegue le prove, e una prova unitaria toccherebbe il profilo reale. I flussi
// sono provati con un daemon vero su una radice temporanea in
// `tests/channel_flow.rs`.
