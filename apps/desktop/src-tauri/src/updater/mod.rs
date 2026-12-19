//! Gli aggiornamenti dell'applicazione (DA7d): i canali Stable e Beta, il
//! controllo all'avvio e ogni ventiquattro ore, «Check now», il download con la
//! verifica della firma e l'installazione, che ferma il daemon e riavvia.
//!
//! Il processo Rust è l'unico a parlare con il plugin di Tauri
//! ([`backend::Real`]); la webview riceve una sola vista, [`UpdateView`],
//! emessa con l'evento [`STATE_EVENT`] soltanto quando cambia, e chiama i
//! comandi `update_check`, `update_download` e `update_install`. Tutte le
//! funzioni qui sono bloccanti e girano su un thread di lavoro.
//!
//! - **Canali.** L'indirizzo del manifest viene dal canale scelto nelle
//!   impostazioni ([`Channel`]); il confronto delle versioni è quello del
//!   plugin, senza override. Un pacchetto pronto non si sostituisce con uno
//!   che non sia più nuovo: cambiare canale non porta indietro un aggiornamento
//!   già scaricato.
//! - **Quando.** Il ritmo è di [`schedule`]: il thread della pianificazione
//!   chiama [`Controller::check`] all'istante che quello decide. Un controllo
//!   automatico che fallisce non mostra nulla; uno chiesto a mano mostra
//!   l'errore.
//! - **Il download.** Con «Download updates automatically» un controllo che
//!   trova un aggiornamento lo scarica e lo verifica subito; i byte restano in
//!   memoria fino alla chiusura, e l'aggiornamento trovato e non installato si
//!   cerca di nuovo al lancio successivo.
//! - **L'installazione** ([`Controller::install`]) è una sequenza attorno a
//!   un'astrazione del daemon ([`DaemonControl`]): lo ferma se risponde e lo
//!   ricorda, scrive il segnaposto ([`pending`]), installa e riavvia; se
//!   l'installazione fallisce toglie il segnaposto, riporta acceso il daemon e
//!   lascia il pacchetto pronto per un altro tentativo.
//!
//! Fuori dall'applicazione installata, o senza la chiave pubblica nel
//! pacchetto, non si controlla: la vista è `unavailable` con il motivo, e
//! l'interfaccia ha una frase per ciascuno.

pub(crate) mod backend;
pub(crate) mod pending;
#[cfg(test)]
mod real;
mod schedule;
#[cfg(test)]
mod tests;

use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager};

use crate::daemon::DaemonError;
use crate::location::{self, Location, Unstable};
use crate::release_notes::Precedence;
use crate::settings::Store;
// Il clic sulla notifica apre le impostazioni su macOS soltanto, dov'è
// `Reopen`: altrove nessuno la seguirebbe.
#[cfg(target_os = "macos")]
use crate::{connections, tray};
use backend::{Backend, Found, Package};

/// Evento alla webview con la vista nuova, emesso soltanto quando la vista cambia.
pub const STATE_EVENT: &str = "update-state";

/// Il controller dell'applicazione: il backend vero sul runtime di Tauri.
pub(crate) type Live = Controller<backend::Real<tauri::Wry>>;

/// I manifest dei due canali (DA7b), sul ramo orfano `update-manifests`: gli
/// indirizzi fissi con cui l'applicazione installata cerca gli aggiornamenti,
/// gli stessi di `apps/desktop/scripts/lib/release-manifest.mjs`.
const STABLE_MANIFEST: &str =
    "https://raw.githubusercontent.com/homun-app/totum-daemon/update-manifests/stable.json";
const BETA_MANIFEST: &str =
    "https://raw.githubusercontent.com/homun-app/totum-daemon/update-manifests/beta.json";

/// Ogni quanti byte aggiornare l'avanzamento quando il server non dichiara la
/// dimensione.
const PROGRESS_STEP: u64 = 1_048_576;

/// Il canale degli aggiornamenti, scelto nelle impostazioni.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Stable,
    Beta,
}

impl Channel {
    /// L'indirizzo del manifest del canale.
    pub fn manifest(self) -> &'static str {
        match self {
            Self::Stable => STABLE_MANIFEST,
            Self::Beta => BETA_MANIFEST,
        }
    }
}

/// Un aggiornamento del manifest: la versione e la data. Le note no.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Release {
    pub version: String,
    /// La data del manifest, com'è scritta; `None` se non c'è.
    pub date: Option<String>,
}

/// Perché da qui non si controlla.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Unavailable {
    /// Fuori dal pacchetto installato, come in sviluppo.
    NotInstalled,
    /// Dal disco immagine.
    DiskImage,
    /// Dalla posizione provvisoria di App Translocation.
    Translocated,
    /// In una cartella che non è Applicazioni.
    NotApplications,
    /// Il pacchetto non porta la chiave pubblica con cui verificare.
    NoKey,
}

impl Unavailable {
    /// Il motivo per cui da `location`, con la chiave pubblica `pubkey`, non
    /// si controlla: `None` quando si controlla. Prima la posizione — in
    /// sviluppo è ciò che l'utente vede e può cambiare —, poi la chiave, che
    /// manca soltanto a un pacchetto costruito prima che il proprietario la
    /// generasse.
    pub fn reason(location: Location, pubkey: &str) -> Option<Self> {
        match location {
            Location::Unbundled => return Some(Self::NotInstalled),
            Location::Unstable(Unstable::DiskImage) => return Some(Self::DiskImage),
            Location::Unstable(Unstable::Translocated) => return Some(Self::Translocated),
            Location::Unstable(Unstable::NotApplications) => return Some(Self::NotApplications),
            Location::Installed => {}
        }
        if pubkey.trim().is_empty() {
            return Some(Self::NoKey);
        }
        None
    }
}

/// La categoria di un fallimento: l'interfaccia la traduce in una frase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    /// Rete o server.
    Network,
    /// La firma non verifica, o non porta la versione annunciata.
    Unverified,
    /// Il daemon non si è fermato: nulla è stato installato.
    DaemonNotStopped,
    /// L'installazione non è riuscita.
    InstallFailed,
    /// L'autenticazione chiesta su Linux è stata annullata.
    Authentication,
    /// Il sistema o il manifest non hanno un aggiornamento per questa
    /// installazione.
    Unsupported,
    /// Un guasto dell'applicazione.
    Internal,
}

/// Che cosa si può rifare dopo un errore.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Next {
    /// L'aggiornamento c'è e non è scaricato.
    Download { update: Release },
    /// Il pacchetto è pronto e l'installazione si può ripetere.
    Install { update: Release },
}

/// Lo stato degli aggiornamenti, come lo vede la webview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum UpdateView {
    /// Non controlla, per il motivo dato.
    Unavailable {
        reason: Unavailable,
        current_version: String,
    },
    Idle {
        current_version: String,
        channel: Channel,
        /// Quando è riuscito l'ultimo controllo; `None` se non c'è mai stato.
        checked_at_ms: Option<u64>,
    },
    Checking {
        current_version: String,
        channel: Channel,
        checked_at_ms: Option<u64>,
    },
    /// C'è un aggiornamento e non si scarica da solo.
    Available {
        current_version: String,
        channel: Channel,
        checked_at_ms: Option<u64>,
        update: Release,
    },
    Downloading {
        current_version: String,
        channel: Channel,
        checked_at_ms: Option<u64>,
        update: Release,
        received_bytes: u64,
        /// `None` se il server non dichiara la dimensione.
        total_bytes: Option<u64>,
    },
    /// Scaricato e verificato: si installa al riavvio.
    Ready {
        current_version: String,
        channel: Channel,
        checked_at_ms: Option<u64>,
        update: Release,
    },
    Installing {
        current_version: String,
        channel: Channel,
        checked_at_ms: Option<u64>,
        update: Release,
    },
    Error {
        current_version: String,
        channel: Channel,
        checked_at_ms: Option<u64>,
        kind: Kind,
        message: String,
        /// Che cosa si può rifare da qui, se qualcosa c'è.
        next: Option<Next>,
    },
}

impl UpdateView {
    /// Quando è riuscito l'ultimo controllo; `None` da dove non si controlla.
    pub fn checked_at_ms(&self) -> Option<u64> {
        match self {
            Self::Idle { checked_at_ms, .. }
            | Self::Checking { checked_at_ms, .. }
            | Self::Available { checked_at_ms, .. }
            | Self::Downloading { checked_at_ms, .. }
            | Self::Ready { checked_at_ms, .. }
            | Self::Installing { checked_at_ms, .. }
            | Self::Error { checked_at_ms, .. } => *checked_at_ms,
            Self::Unavailable { .. } => None,
        }
    }
}

/// Chi ha chiesto l'operazione: il ritmo automatico non mostra i propri errori,
/// un pulsante sì.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Automatic,
    Manual,
}

/// Un fallimento, tipizzato: la categoria è ciò che l'interfaccia mostra, il
/// messaggio è il dettaglio tecnico.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Failed { kind: Kind, message: String },
}

impl Error {
    pub fn internal(message: impl Into<String>) -> Self {
        Self::Failed {
            kind: Kind::Internal,
            message: message.into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failed { kind, message } => write!(formatter, "{kind:?}: {message}"),
        }
    }
}

/// Ciò che il controller fa accadere fuori da sé: le finestre e le notifiche.
pub(crate) struct Hooks {
    /// La vista è cambiata.
    pub changed: Box<dyn Fn(&UpdateView) + Send + Sync>,
    /// Un pacchetto è pronto per una versione che non è stata ancora annunciata.
    pub ready: Box<dyn Fn(&str) + Send + Sync>,
}

/// Il daemon per l'installazione: la produzione lo ferma e lo avvia con i
/// percorsi di DA2, le prove registrano le chiamate.
pub(crate) trait DaemonControl {
    /// Il daemon risponde, o tiene ancora l'endpoint: c'è da fermarlo.
    fn occupied(&self) -> bool;
    fn stop(&mut self) -> Result<(), DaemonError>;
    fn start(&mut self) -> Result<(), DaemonError>;
}

/// Lo stato degli aggiornamenti, condiviso fra i comandi, il thread della
/// pianificazione e le finestre. Una operazione per volta: chi arriva mentre
/// un'altra dura attende che finisca.
pub(crate) struct Controller<B: Backend> {
    backend: B,
    store: Arc<Store>,
    view: Mutex<UpdateView>,
    /// L'aggiornamento trovato e non ancora scaricato.
    found: Mutex<Option<Found<B::Release>>>,
    /// Il pacchetto scaricato e verificato, pronto da installare.
    ready: Mutex<Option<Package<B::Release>>>,
    operation: Mutex<()>,
    /// Quando è cominciato l'ultimo controllo di questa esecuzione.
    attempted: Mutex<Option<u64>>,
    halted: AtomicBool,
    wake: Sender<()>,
    inbox: Mutex<Option<Receiver<()>>>,
    hooks: Hooks,
}

impl<B: Backend> Controller<B> {
    /// Il controller con il backend, le preferenze e ciò che l'applicazione
    /// è: `unavailable` è il motivo per cui da qui non si controlla, se c'è.
    pub(crate) fn new(
        backend: B,
        store: Arc<Store>,
        unavailable: Option<Unavailable>,
        hooks: Hooks,
    ) -> Self {
        let (wake, inbox) = mpsc::channel();
        let settings = store.current();
        let view = match unavailable {
            Some(reason) => UpdateView::Unavailable {
                reason,
                current_version: crate::VERSION.to_owned(),
            },
            None => UpdateView::Idle {
                current_version: crate::VERSION.to_owned(),
                channel: settings.updates.channel,
                checked_at_ms: settings.last_update_check,
            },
        };
        Self {
            backend,
            store,
            view: Mutex::new(view),
            found: Mutex::new(None),
            ready: Mutex::new(None),
            operation: Mutex::new(()),
            attempted: Mutex::new(None),
            halted: AtomicBool::new(false),
            wake,
            inbox: Mutex::new(Some(inbox)),
            hooks,
        }
    }

    /// L'ultima vista.
    pub(crate) fn current(&self) -> UpdateView {
        locked(&self.view).clone()
    }

    /// Se da qui si controlla.
    pub(crate) fn updatable(&self) -> bool {
        !matches!(self.current(), UpdateView::Unavailable { .. })
    }

    /// Cerca un aggiornamento sul canale scelto; con il download automatico lo
    /// scarica e lo verifica. `now_ms` è l'istante dell'orologio, che diventa
    /// la data dell'ultimo controllo se riesce.
    pub(crate) fn check(&self, origin: Origin, now_ms: u64) -> Result<UpdateView, Error> {
        if !self.updatable() {
            return Ok(self.current());
        }
        let attempted = *locked(&self.attempted);
        let _operation = locked(&self.operation);
        // Un controllo è passato mentre questo aspettava: il ritmo automatico
        // non ne fa un altro; «Check now» sì, perché l'utente l'ha chiesto.
        if origin == Origin::Automatic && *locked(&self.attempted) != attempted {
            return Ok(self.current());
        }
        self.perform_check(origin, now_ms)
    }

    fn perform_check(&self, origin: Origin, now_ms: u64) -> Result<UpdateView, Error> {
        *locked(&self.attempted) = Some(now_ms);
        let before = self.current();
        let preferences = self.store.current().updates;
        let common = Common {
            channel: preferences.channel,
            checked_at_ms: before.checked_at_ms(),
        };
        self.publish(UpdateView::Checking {
            current_version: crate::VERSION.to_owned(),
            channel: common.channel,
            checked_at_ms: common.checked_at_ms,
        });
        let found = match self.backend.check(preferences.channel) {
            Ok(found) => found,
            Err(error) => {
                self.check_failed(origin, &common, &error);
                return Err(error);
            }
        };
        // Il controllo è riuscito: da qui la data che le viste mostrano è
        // quella di adesso, che il documento ricorda.
        let common = Common {
            checked_at_ms: Some(now_ms),
            ..common
        };
        let Some(found) = found else {
            // Nessun aggiornamento sul canale. Un pacchetto pronto resta
            // pronto: è verificato e più nuovo di questa versione.
            *locked(&self.found) = None;
            self.record(Some(now_ms));
            self.publish(self.rest(&common, Some(now_ms)));
            return Ok(self.current());
        };
        // Ciò che si è trovato non è più nuovo di un pacchetto già pronto: il
        // pacchetto resta.
        if locked(&self.ready)
            .as_ref()
            .is_some_and(|ready| !newer(&found.release.version, &ready.release.version))
        {
            *locked(&self.found) = None;
            self.record(Some(now_ms));
            self.publish(self.rest(&common, Some(now_ms)));
            return Ok(self.current());
        }
        if !preferences.auto_download {
            *locked(&self.found) = Some(found.clone());
            self.record(Some(now_ms));
            self.publish(self.available(&common, &found.release));
            return Ok(self.current());
        }
        match self.fetch(origin, &common, &found) {
            Ok(()) => {
                *locked(&self.found) = None;
                self.record(Some(now_ms));
                Ok(self.current())
            }
            Err(error) => {
                // Il controllo è riuscito, il download no: l'aggiornamento c'è
                // e resta da scaricare, e la data dell'ultimo controllo non
                // si scrive — si riprova dopo l'attesa breve.
                *locked(&self.found) = Some(found.clone());
                self.record(None);
                Err(error)
            }
        }
    }

    /// Scarica e verifica l'aggiornamento trovato, con l'avanzamento; se
    /// riesce, il pacchetto è pronto e lo si annuncia.
    fn fetch(
        &self,
        origin: Origin,
        common: &Common,
        found: &Found<B::Release>,
    ) -> Result<(), Error> {
        let downloading = |received_bytes: u64, total_bytes: Option<u64>| UpdateView::Downloading {
            current_version: crate::VERSION.to_owned(),
            channel: common.channel,
            checked_at_ms: common.checked_at_ms,
            update: found.release.clone(),
            received_bytes,
            total_bytes,
        };
        self.publish(downloading(0, None));
        // L'avanzamento si emette quando cambia la percentuale, o ogni MiB se
        // la dimensione non è nota: non a ogni lettura.
        let mut shown: Option<(Option<u8>, u64)> = None;
        let downloaded = self.backend.download(found, &mut |received, total| {
            let percent = percent(received, total);
            let changed = match (percent, shown) {
                // Con la dimensione nota: quando cambia la percentuale.
                (Some(percent), Some((Some(shown_percent), _))) => percent != shown_percent,
                // Senza: ogni MiB ricevuto.
                (None, Some((None, shown_bytes))) => {
                    received.saturating_sub(shown_bytes) >= PROGRESS_STEP
                }
                _ => true,
            };
            if changed {
                shown = Some((percent, received));
                self.publish(downloading(received, total));
            }
        });
        let package = match downloaded {
            Ok(package) => package,
            Err(error) => {
                self.download_failed(origin, common, found, &error);
                return Err(error);
            }
        };
        *locked(&self.ready) = Some(package);
        self.publish(self.ready_view(common, &found.release));
        self.announce(&found.release.version);
        Ok(())
    }

    /// Scarica l'aggiornamento trovato e non ancora scaricato: «Download» col
    /// download automatico spento, o un altro tentativo dopo un errore.
    pub(crate) fn download(&self) -> Result<UpdateView, Error> {
        if !self.updatable() {
            return Ok(self.current());
        }
        let _operation = locked(&self.operation);
        let Some(found) = locked(&self.found).clone() else {
            return Ok(self.current());
        };
        let before = self.current();
        let common = Common::of(&before);
        match self.fetch(Origin::Manual, &common, &found) {
            Ok(()) => {
                *locked(&self.found) = None;
                Ok(self.current())
            }
            Err(error) => Err(error),
        }
    }

    /// «Restart to update»: ferma il daemon se c'è e lo ricorda, scrive il
    /// segnaposto, installa e riavvia. Il pacchetto resta pronto finché
    /// l'installazione non è riuscita, così un altro tentativo lo ritrova.
    pub(crate) fn install<D: DaemonControl>(
        &self,
        daemon: &mut D,
        config: &Path,
    ) -> Result<UpdateView, Error> {
        if !self.updatable() {
            return Ok(self.current());
        }
        let _operation = locked(&self.operation);
        // Il pacchetto resta qui per tutto il passo.
        let ready = locked(&self.ready);
        let Some(package) = ready.as_ref() else {
            return Ok(self.current());
        };
        let common = Common::of(&self.current());
        self.publish(UpdateView::Installing {
            current_version: crate::VERSION.to_owned(),
            channel: common.channel,
            checked_at_ms: common.checked_at_ms,
            update: package.release.clone(),
        });
        // Da ogni errore di questo passo il pacchetto è ancora pronto.
        let retry = Some(Next::Install {
            update: package.release.clone(),
        });
        // 1. Il daemon: fermo prima dell'installazione, e ricordato se era acceso.
        let was_running = daemon.occupied();
        if was_running && let Err(error) = daemon.stop() {
            // Se non si ferma entro la scadenza l'aggiornamento si arresta, e
            // il daemon resta com'è.
            let error = Error::Failed {
                kind: Kind::DaemonNotStopped,
                message: error.to_string(),
            };
            self.publish_error(&common, error.clone(), retry.clone());
            return Err(error);
        }
        // 2. Il segnaposto, prima di `install`: su Windows il processo termina
        //    lì, senza eventi di uscita.
        let placeholder = pending::Pending {
            schema_version: pending::SCHEMA_VERSION,
            version: package.release.version.clone(),
            restart_daemon: was_running,
        };
        if let Err(error) = pending::write(config, &placeholder) {
            self.restore_daemon(daemon, was_running);
            let error = Error::Failed {
                kind: Kind::InstallFailed,
                message: format!("{}: {}", pending::FILE, crate::io_detail(&error)),
            };
            self.publish_error(&common, error.clone(), retry.clone());
            return Err(error);
        }
        // 3. L'installazione. Su Windows il plugin avvia l'installer e termina
        //    il processo: di qui non si passa.
        if let Err(error) = self.backend.install(package) {
            // 4. Fallita: il segnaposto va via, il daemon torna acceso se lo
            //    era, e il pacchetto resta pronto.
            let _ = pending::remove(config);
            self.restore_daemon(daemon, was_running);
            self.publish_error(&common, error.clone(), retry.clone());
            return Err(error);
        }
        // Installata: l'applicazione riavvia da sé. Se non ci riesce, il
        // pacchetto nuovo è al suo posto e il segnaposto resta per l'avvio che
        // seguirà.
        if let Err(error) = self.backend.restart() {
            let error = Error::internal(format!(
                "the update is installed, but the application did not restart: {error}"
            ));
            self.publish_error(&common, error.clone(), retry.clone());
            return Err(error);
        }
        Ok(self.current())
    }

    fn restore_daemon<D: DaemonControl>(&self, daemon: &mut D, was_running: bool) {
        if was_running && let Err(error) = daemon.start() {
            eprintln!(
                "totum-desktop: updates: il daemon non è ripartito dopo l'aggiornamento non installato: {error}"
            );
        }
    }

    /// Un pacchetto è pronto: la notifica, una volta per versione finché resta
    /// da installare.
    fn announce(&self, version: &str) {
        if self.store.current().announced_update.as_deref() == Some(version) {
            return;
        }
        if let Err(error) = self.store.set_announced_update(Some(version)) {
            eprintln!(
                "totum-desktop: updates: l'annuncio non è scritto: {}",
                crate::io_detail(&error)
            );
        }
        (self.hooks.ready)(version);
    }

    fn check_failed(&self, origin: Origin, common: &Common, error: &Error) {
        match origin {
            // Un controllo automatico che fallisce non mostra nulla.
            Origin::Automatic => self.publish(self.rest(common, common.checked_at_ms)),
            Origin::Manual => {
                let next = self.next();
                self.publish_error(common, error.clone(), next);
            }
        }
    }

    fn download_failed(
        &self,
        origin: Origin,
        common: &Common,
        found: &Found<B::Release>,
        error: &Error,
    ) {
        match origin {
            // L'aggiornamento c'è e resta da scaricare: la riga lo dice, senza
            // l'errore di una rete che manca per un momento.
            Origin::Automatic => self.publish(self.available(common, &found.release)),
            Origin::Manual => {
                let next = self.next();
                self.publish_error(common, error.clone(), next);
            }
        }
    }

    /// Che cosa si può rifare: un pacchetto pronto si installa, altrimenti un
    /// aggiornamento trovato si scarica.
    fn next(&self) -> Option<Next> {
        locked(&self.ready)
            .as_ref()
            .map(|package| Next::Install {
                update: package.release.clone(),
            })
            .or_else(|| {
                locked(&self.found).as_ref().map(|found| Next::Download {
                    update: found.release.clone(),
                })
            })
    }

    /// L'errore, con ciò che si può rifare da lì.
    fn publish_error(&self, common: &Common, error: Error, next: Option<Next>) {
        let Error::Failed { kind, message } = &error;
        self.publish(UpdateView::Error {
            current_version: crate::VERSION.to_owned(),
            channel: common.channel,
            checked_at_ms: common.checked_at_ms,
            kind: *kind,
            message: message.clone(),
            next,
        });
    }

    /// L'aggiornamento c'è e aspetta «Download».
    fn available(&self, common: &Common, update: &Release) -> UpdateView {
        UpdateView::Available {
            current_version: crate::VERSION.to_owned(),
            channel: common.channel,
            checked_at_ms: common.checked_at_ms,
            update: update.clone(),
        }
    }

    /// Il pacchetto è pronto: si installa al riavvio.
    fn ready_view(&self, common: &Common, update: &Release) -> UpdateView {
        UpdateView::Ready {
            current_version: crate::VERSION.to_owned(),
            channel: common.channel,
            checked_at_ms: common.checked_at_ms,
            update: update.clone(),
        }
    }

    /// Dopo un controllo che non ha lasciato nulla di nuovo da fare: il
    /// pacchetto pronto, se c'è, altrimenti lo stato quieto con la data data.
    fn rest(&self, common: &Common, checked_at_ms: Option<u64>) -> UpdateView {
        match locked(&self.ready).as_ref() {
            Some(package) => self.ready_view(common, &package.release),
            None => UpdateView::Idle {
                current_version: crate::VERSION.to_owned(),
                channel: common.channel,
                checked_at_ms,
            },
        }
    }

    /// Il ritmo automatico: quanto manca al prossimo controllo, o `None` se da
    /// qui non si controlla.
    pub(crate) fn next_delay(&self, launched_at_ms: u64, now_ms: u64) -> Option<Duration> {
        if !self.updatable() {
            return None;
        }
        let settings = self.store.current();
        Some(Duration::from_millis(schedule::delay(&schedule::Moment {
            launched_at_ms,
            now_ms,
            attempted_ms: *locked(&self.attempted),
            last_check_ms: settings.last_update_check,
            pending: settings.pending_update.is_some(),
        })))
    }

    /// Il thread che fa i controlli automatici: attende l'istante deciso dal
    /// ritmo, controlla, e ricomincia. Da una posizione senza aggiornamenti non
    /// parte: `None`.
    pub(crate) fn spawn_scheduler(self: &Arc<Self>, launched_at_ms: u64) -> Option<JoinHandle<()>> {
        if !self.updatable() {
            return None;
        }
        let inbox = locked(&self.inbox).take();
        let controller = Arc::clone(self);
        thread::Builder::new()
            .name("totum-desktop-updates".to_owned())
            .spawn(move || {
                let Some(inbox) = inbox else {
                    return;
                };
                loop {
                    if controller.halted() {
                        return;
                    }
                    let delay = controller
                        .next_delay(launched_at_ms, crate::now_ms())
                        .unwrap_or(Duration::MAX);
                    match inbox.recv_timeout(delay) {
                        Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                    if controller.halted() {
                        return;
                    }
                    if let Err(error) = controller.check(Origin::Automatic, crate::now_ms()) {
                        eprintln!("totum-desktop: updates: {error}");
                    }
                }
            })
            .ok()
    }

    /// Ferma il thread della pianificazione al giro successivo.
    pub(crate) fn halt(&self) {
        self.halted.store(true, Ordering::Relaxed);
        let _ = self.wake.send(());
    }

    fn halted(&self) -> bool {
        self.halted.load(Ordering::Relaxed)
    }

    /// Scrive ciò che il documento ricorda di un controllo: la data, quando
    /// gliene viene una — un controllo senza esito non la cambia —, e
    /// l'aggiornamento trovato e non installato, che è un pacchetto pronto
    /// prima ancora di un aggiornamento appena trovato.
    fn record(&self, checked_at_ms: Option<u64>) {
        let pending = locked(&self.ready)
            .as_ref()
            .map(|package| package.release.version.clone())
            .or_else(|| {
                locked(&self.found)
                    .as_ref()
                    .map(|found| found.release.version.clone())
            });
        if let Err(error) = self.store.record_update(checked_at_ms, pending.as_deref()) {
            eprintln!(
                "totum-desktop: updates: lo stato del controllo non è scritto: {}",
                crate::io_detail(&error)
            );
        }
    }

    /// La vista cambia soltanto quando cambia: chi ascolta non riceve ripetizioni.
    fn publish(&self, next: UpdateView) {
        let mut current = locked(&self.view);
        if *current == next {
            return;
        }
        *current = next.clone();
        drop(current);
        (self.hooks.changed)(&next);
    }
}

/// La chiave pubblica degli aggiornamenti, dal `plugins.updater.pubkey` del
/// pacchetto: la stessa che il plugin legge dalla configurazione. Vuota finché
/// il proprietario non la genera, e allora non si controlla.
pub(crate) fn pubkey(plugins: &tauri::utils::config::PluginConfig) -> String {
    plugins
        .0
        .get("updater")
        .and_then(|value| value.get("pubkey"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Il controller dell'applicazione: il plugin di Tauri con la chiave pubblica
/// del pacchetto, e la posizione dell'eseguibile che decide se da qui si
/// controlla. La vista nuova va alle finestre con l'evento; un pacchetto pronto
/// porta la notifica — e su macOS il clic la apre sulle impostazioni.
pub(crate) fn controller(app: &tauri::App, store: Arc<Store>) -> Arc<Live> {
    let pubkey = pubkey(&app.config().plugins);
    let home = app.path().home_dir().ok();
    let unavailable = Unavailable::reason(location::current(home), &pubkey);
    match unavailable {
        Some(reason) => eprintln!("totum-desktop: updates: non controlla ({reason:?})"),
        None => eprintln!("totum-desktop: updates: controlla il canale delle preferenze"),
    }
    let events = app.handle().clone();
    let notices = app.handle().clone();
    Arc::new(Controller::new(
        backend::Real::new(app.handle().clone(), pubkey),
        store,
        unavailable,
        Hooks {
            changed: Box::new(move |view| {
                if let Err(error) = events.emit(STATE_EVENT, view) {
                    eprintln!("totum-desktop: {error}");
                }
            }),
            ready: Box::new(move |version| {
                // Su macOS l'attivazione dell'applicazione — il clic sulla
                // notifica — arriva come `Reopen`, e apre la pagina promessa.
                #[cfg(target_os = "macos")]
                if let Some(follow_up) = notices.try_state::<tray::FollowUp>() {
                    follow_up.set(connections::Page::Settings);
                }
                crate::notifications::show(
                    &notices,
                    &crate::notifications::Notice::UpdateReady {
                        version: version.to_owned(),
                    },
                );
            }),
        },
    ))
}

/// Ciò che le fasi di un'operazione hanno in comune: il canale e la data
/// dell'ultimo controllo, che una fase transitiva non cambia.
struct Common {
    channel: Channel,
    checked_at_ms: Option<u64>,
}

impl Common {
    /// Dalla vista da cui si parte; soltanto la vista di chi non controlla non
    /// ha un canale, e da lì non si parte.
    fn of(view: &UpdateView) -> Self {
        Self {
            channel: match view {
                UpdateView::Unavailable { .. } => Channel::Stable,
                UpdateView::Idle { channel, .. }
                | UpdateView::Checking { channel, .. }
                | UpdateView::Available { channel, .. }
                | UpdateView::Downloading { channel, .. }
                | UpdateView::Ready { channel, .. }
                | UpdateView::Installing { channel, .. }
                | UpdateView::Error { channel, .. } => *channel,
            },
            checked_at_ms: view.checked_at_ms(),
        }
    }
}

/// `candidate` è più nuova di `ready`? Senza una versione semantica per
/// entrambe non lo si sa, e si lascia il posto a ciò che si è trovato.
fn newer(candidate: &str, ready: &str) -> bool {
    match (Precedence::parse(candidate), Precedence::parse(ready)) {
        (Some(candidate), Some(ready)) => candidate > ready,
        _ => true,
    }
}

/// La percentuale di avanzamento, quando la dimensione è nota.
fn percent(received: u64, total: Option<u64>) -> Option<u8> {
    let total = total.filter(|total| *total > 0)?;
    Some(u8::try_from(u128::from(received) * 100 / u128::from(total)).unwrap_or(100))
}

// Le callback dell'interfaccia non hanno un chiamante a cui restituire un
// errore: un lock avvelenato da un altro thread si usa lo stesso.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
