//! Le prove degli aggiornamenti con un backend finto: la macchina degli stati
//! con l'errore da ognuno, il ritmo che il controller dà al thread, e la
//! sequenza di installazione con un daemon finto — acceso, fermo, che non si
//! ferma — e con `install` che fallisce. Le preferenze sono uno `Store` vero su
//! una cartella temporanea, così si prova anche ciò che il documento ricorda.
//!
//! Il backend vero non ha opzioni: le sue prove sono in `real`.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::json;

use super::{
    Channel, Controller, DaemonControl, Error, Hooks, Kind, Location, Next, Origin, Release,
    Unavailable, Unstable, UpdateView, backend, pending,
};
use crate::daemon::DaemonError;
use crate::settings::{Onboarding, Settings, Store, UpdatePreferences};
use crate::updater::backend::{Backend, Found, Package};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// Una cartella di prova univoca, mai la configurazione reale.
fn scratch() -> PathBuf {
    let directory = std::env::temp_dir().join(format!(
        "totum-desktop-updater-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("cartella di prova");
    directory
}

const SECOND: u64 = 1_000;
const MINUTE: u64 = 60 * SECOND;

/// Ciò che il backend finto fa e ha fatto. Le risposte del controllo si
/// consumano in ordine; esaurite, il controllo fallisce con un errore interno
/// che lo dice.
#[derive(Default)]
struct Script {
    checks: VecDeque<Result<Option<Release>, Error>>,
    /// Le letture che il download annuncia prima di finire.
    progress: Vec<(u64, Option<u64>)>,
    download: Option<Result<Vec<u8>, Error>>,
    install: Option<Result<(), Error>>,
    restart: Option<Result<(), Error>>,
    /// Le chiamate, nell'ordine.
    log: Vec<String>,
}

impl Script {
    fn finds(&mut self, version: &str) {
        self.checks.push_back(Ok(Some(release(version))));
    }

    fn finds_nothing(&mut self) {
        self.checks.push_back(Ok(None));
    }

    fn fails_with(&mut self, kind: Kind, message: &str) {
        self.checks.push_back(Err(Error::Failed {
            kind,
            message: message.to_owned(),
        }));
    }
}

/// Il backend finto: l'aggiornamento trovato è la sua versione, il pacchetto i
/// byte che il copione dà.
#[derive(Clone)]
struct Fake(Arc<Mutex<Script>>);

impl Fake {
    fn scripted(script: Script) -> Self {
        Self(Arc::new(Mutex::new(script)))
    }

    fn script(&self) -> MutexGuard<'_, Script> {
        locked(&self.0)
    }
}

impl Backend for Fake {
    type Release = String;

    fn check(&self, channel: Channel) -> Result<Option<Found<String>>, Error> {
        let mut script = self.script();
        script.log.push(format!("check {channel:?}"));
        match script.checks.pop_front() {
            Some(Ok(Some(release))) => Ok(Some(Found {
                inner: release.version.clone(),
                release,
            })),
            Some(Ok(None)) => Ok(None),
            Some(Err(error)) => Err(error),
            None => Err(Error::internal("il copione non ha altri controlli")),
        }
    }

    fn download(
        &self,
        found: &Found<String>,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<Package<String>, Error> {
        let mut script = self.script();
        script
            .log
            .push(format!("download {}", found.release.version));
        let reported = script.progress.clone();
        for (received, total) in &reported {
            progress(*received, *total);
        }
        match script.download.clone() {
            Some(Ok(bytes)) => Ok(Package {
                release: found.release.clone(),
                bytes,
                inner: found.inner.clone(),
            }),
            Some(Err(error)) => Err(error),
            None => Err(Error::internal("il copione non ha un download")),
        }
    }

    fn install(&self, package: &Package<String>) -> Result<(), Error> {
        let mut script = self.script();
        script
            .log
            .push(format!("install {}", package.release.version));
        script.install.clone().unwrap_or(Ok(()))
    }

    fn restart(&self) -> Result<(), Error> {
        let mut script = self.script();
        script.log.push("restart".to_owned());
        script.restart.clone().unwrap_or(Ok(()))
    }
}

/// Il daemon finto: se era occupato, e se fermarsi o ripartire riesce.
#[derive(Clone, Default)]
struct FakeDaemon {
    occupied: bool,
    stop_fails: bool,
    start_fails: bool,
    log: Arc<Mutex<Vec<&'static str>>>,
}

impl FakeDaemon {
    fn calls(&self) -> Vec<&'static str> {
        locked(&self.log).clone()
    }
}

impl DaemonControl for FakeDaemon {
    fn occupied(&self) -> bool {
        locked(&self.log).push("occupied");
        self.occupied
    }

    fn stop(&mut self) -> Result<(), DaemonError> {
        locked(&self.log).push("stop");
        if self.stop_fails {
            Err(DaemonError::StillRunning {
                timeout: Duration::from_secs(15),
            })
        } else {
            Ok(())
        }
    }

    fn start(&mut self) -> Result<(), DaemonError> {
        locked(&self.log).push("start");
        if self.start_fails {
            Err(DaemonError::BinaryMissing {
                path: PathBuf::from("/app/totum-daemon"),
            })
        } else {
            Ok(())
        }
    }
}

/// Ciò che il controller fa accadere, registrato.
#[derive(Default)]
struct Seen {
    views: Mutex<Vec<UpdateView>>,
    announced: Mutex<Vec<String>>,
}

impl Seen {
    fn hooks(self: &Arc<Self>) -> Hooks {
        Hooks {
            changed: {
                let seen = Arc::clone(self);
                Box::new(move |view| locked(&seen.views).push(view.clone()))
            },
            ready: {
                let seen = Arc::clone(self);
                Box::new(move |version| {
                    locked(&seen.announced).push(version.to_owned());
                })
            },
        }
    }

    fn states(&self) -> Vec<&'static str> {
        locked(&self.views).iter().map(state).collect()
    }

    fn views(&self) -> Vec<UpdateView> {
        locked(&self.views).clone()
    }
}

fn state(view: &UpdateView) -> &'static str {
    match view {
        UpdateView::Unavailable { .. } => "unavailable",
        UpdateView::Idle { .. } => "idle",
        UpdateView::Checking { .. } => "checking",
        UpdateView::Available { .. } => "available",
        UpdateView::Downloading { .. } => "downloading",
        UpdateView::Ready { .. } => "ready",
        UpdateView::Installing { .. } => "installing",
        UpdateView::Error { .. } => "error",
    }
}

/// La categoria di un fallimento.
fn kind(error: &Error) -> Kind {
    match error {
        Error::Failed { kind, .. } => *kind,
    }
}

fn release(version: &str) -> Release {
    Release {
        version: version.to_owned(),
        date: Some("2026-12-19T10:00:00Z".to_owned()),
    }
}

fn failed(kind: Kind, message: &str) -> Error {
    Error::Failed {
        kind,
        message: message.to_owned(),
    }
}

/// Il controller sotto prova, con il backend finto, le preferenze su una
/// cartella temporanea e ciò che ha fatto accadere.
struct Rig {
    controller: Arc<Controller<Fake>>,
    store: Arc<Store>,
    seen: Arc<Seen>,
    backend: Fake,
    directory: PathBuf,
}

impl Rig {
    fn calls(&self) -> Vec<String> {
        self.backend.script().log.clone()
    }

    fn script(&self) -> MutexGuard<'_, Script> {
        self.backend.script()
    }

    fn check(&self, origin: Origin, now_ms: u64) -> Result<UpdateView, Error> {
        self.controller.check(origin, now_ms)
    }

    fn clean_up(&self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// Un controller installato — si controlla — con il download automatico acceso
/// o spento.
fn rig(script: Script, auto_download: bool) -> Rig {
    rig_at(scratch(), script, auto_download, None)
}

fn rig_at(
    directory: PathBuf,
    script: Script,
    auto_download: bool,
    unavailable: Option<Unavailable>,
) -> Rig {
    let store = Arc::new(Store::load(directory.join(crate::settings::FILE)));
    store.replace(Settings {
        onboarding: Onboarding::Done,
        updates: UpdatePreferences {
            channel: Channel::Stable,
            auto_download,
        },
        ..Settings::default()
    });
    let seen = Arc::new(Seen::default());
    let backend = Fake::scripted(script);
    let controller = Arc::new(Controller::new(
        backend.clone(),
        Arc::clone(&store),
        unavailable,
        seen.hooks(),
    ));
    Rig {
        controller,
        store,
        seen,
        backend,
        directory,
    }
}

/// Un pacchetto pronto da installare, con il download riuscito.
fn ready(version: &str) -> Script {
    let mut script = Script::default();
    script.finds(version);
    script.download = Some(Ok(b"pacchetto".to_vec()));
    script
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Il segnaposto nella cartella di configurazione, letto e tolto.
fn placeholder(directory: &Path) -> Option<pending::Pending> {
    match pending::take(directory) {
        pending::Taken::Found(found) => Some(found),
        pending::Taken::None => None,
        pending::Taken::Invalid(detail) => panic!("segnaposto non compreso: {detail}"),
    }
}

#[test]
fn the_view_starts_from_what_the_application_is() {
    // Fuori dal pacchetto installato: non si controlla, col motivo della posizione.
    for (location, reason) in [
        (Location::Unbundled, Unavailable::NotInstalled),
        (
            Location::Unstable(Unstable::DiskImage),
            Unavailable::DiskImage,
        ),
        (
            Location::Unstable(Unstable::Translocated),
            Unavailable::Translocated,
        ),
        (
            Location::Unstable(Unstable::NotApplications),
            Unavailable::NotApplications,
        ),
    ] {
        assert_eq!(
            Unavailable::reason(location, "chiave"),
            Some(reason),
            "{location:?}"
        );
    }
    // Senza la chiave pubblica non c'è verifica possibile: da un pacchetto
    // installato, anche con spazi attorno.
    for pubkey in ["", "  \n"] {
        assert_eq!(
            Unavailable::reason(Location::Installed, pubkey),
            Some(Unavailable::NoKey)
        );
    }
    assert_eq!(Unavailable::reason(Location::Installed, "chiave"), None);
    // La posizione viene prima della chiave: in sviluppo, dove la chiave
    // manca come nel pacchetto di oggi, la frase è quella della posizione —
    // è ciò che l'utente può cambiare —.
    assert_eq!(
        Unavailable::reason(Location::Unbundled, ""),
        Some(Unavailable::NotInstalled)
    );
    assert_eq!(
        Unavailable::reason(Location::Unstable(Unstable::DiskImage), ""),
        Some(Unavailable::DiskImage)
    );

    // La prima vista: quieta, col canale e la data dell'ultimo controllo che il
    // documento ricorda.
    let directory = scratch();
    let store = store_at(&directory);
    store.replace(Settings {
        updates: UpdatePreferences {
            channel: Channel::Beta,
            auto_download: false,
        },
        last_update_check: Some(42),
        ..Settings::default()
    });
    let seen = Arc::new(Seen::default());
    let controller = Controller::new(Fake::scripted(Script::default()), store, None, seen.hooks());
    assert_eq!(
        controller.current(),
        UpdateView::Idle {
            current_version: crate::VERSION.to_owned(),
            channel: Channel::Beta,
            checked_at_ms: Some(42),
        }
    );
    // Quieta, non annunciata: nessuna vista è cambiata.
    assert!(seen.views().is_empty());
    // Da dove non si controlla, la vista dice il motivo e la versione.
    let seen = Arc::new(Seen::default());
    let controller = Controller::new(
        Fake::scripted(Script::default()),
        store_at(&directory),
        Some(Unavailable::NoKey),
        seen.hooks(),
    );
    assert_eq!(
        controller.current(),
        UpdateView::Unavailable {
            reason: Unavailable::NoKey,
            current_version: crate::VERSION.to_owned(),
        }
    );
    let _ = std::fs::remove_dir_all(&directory);
}

fn store_at(directory: &Path) -> Arc<Store> {
    Arc::new(Store::load(directory.join(crate::settings::FILE)))
}

#[test]
fn from_where_the_app_cannot_update_nothing_is_asked_of_the_backend() {
    let mut script = Script::default();
    script.finds("9.9.9");
    let rig = rig_at(scratch(), script, true, Some(Unavailable::NotInstalled));
    // I comandi restituiscono la vista e non toccano il backend né il daemon.
    let unavailable = rig.controller.current();
    assert_eq!(rig.check(Origin::Manual, 1), Ok(unavailable.clone()));
    assert_eq!(rig.controller.download(), Ok(unavailable.clone()));
    let mut daemon = FakeDaemon {
        occupied: true,
        ..FakeDaemon::default()
    };
    assert_eq!(
        rig.controller.install(&mut daemon, &rig.directory),
        Ok(unavailable)
    );
    assert!(rig.calls().is_empty(), "{:?}", rig.calls());
    assert!(daemon.calls().is_empty());
    // Nessun thread della pianificazione, e nessuna attesa.
    assert!(rig.controller.spawn_scheduler(0).is_none());
    assert_eq!(rig.controller.next_delay(0, 0), None);
    rig.clean_up();
}

#[test]
fn a_check_that_finds_nothing_quiets_down_and_records_the_moment() {
    let rig = rig(Script::default(), true);
    assert_eq!(rig.controller.current().checked_at_ms(), None);

    // Un controllo che non trova nulla: la vista passa per `checking` e torna
    // quieta con la data nuova, che il documento ricorda.
    rig.script().finds_nothing();
    let now = 100 * SECOND;
    let view = rig.check(Origin::Automatic, now).expect("controllo");
    assert_eq!(state(&view), "idle");
    assert_eq!(view.checked_at_ms(), Some(now));
    assert_eq!(rig.seen.states(), ["checking", "idle"]);
    assert_eq!(rig.calls(), ["check Stable"]);
    assert_eq!(rig.store.current().last_update_check, Some(now));
    assert_eq!(rig.store.current().pending_update, None);
    // Da qui, il ritmo: ventiquattro ore dal controllo riuscito.
    assert_eq!(
        rig.controller.next_delay(0, now),
        Some(Duration::from_millis(86_400_000))
    );
    // Un secondo controllo con la stessa risposta non è un cambiamento di vista
    // oltre a `checking`, e la data segue.
    rig.script().finds_nothing();
    let view = rig
        .check(Origin::Automatic, now + MINUTE)
        .expect("controllo");
    assert_eq!(view.checked_at_ms(), Some(now + MINUTE));
    assert_eq!(rig.calls(), ["check Stable", "check Stable"]);
    assert!(placeholder(&rig.directory).is_none());
    rig.clean_up();
}

#[test]
fn a_found_update_is_offered_when_the_download_is_not_automatic() {
    let mut script = Script::default();
    script.finds("1.2.0");
    let rig = rig(script, false);
    let view = rig.check(Origin::Automatic, MINUTE).expect("controllo");
    assert_eq!(
        view,
        UpdateView::Available {
            current_version: crate::VERSION.to_owned(),
            channel: Channel::Stable,
            checked_at_ms: Some(MINUTE),
            update: release("1.2.0"),
        }
    );
    assert_eq!(rig.seen.states(), ["checking", "available"]);
    // Trovato e non installato: il documento lo ricorda, col la data del controllo.
    assert_eq!(rig.store.current().pending_update.as_deref(), Some("1.2.0"));
    assert_eq!(rig.store.current().last_update_check, Some(MINUTE));
    assert!(locked(&rig.seen.announced).is_empty());

    // «Download»: l'avanzamento, poi pronto e annunciato. La percentuale si
    // emette quando cambia — 10 %, 20 %, 20 % di nuovo no, 29 %, 100 % —, più
    // la prima lettura.
    {
        let mut script = rig.script();
        script.progress = vec![
            (10, Some(100)),
            (20, Some(100)),
            (20, Some(100)),
            (29, Some(100)),
            (100, Some(100)),
        ];
        script.download = Some(Ok(b"pacchetto".to_vec()));
    }
    assert_eq!(
        rig.controller.download(),
        Ok(UpdateView::Ready {
            current_version: crate::VERSION.to_owned(),
            channel: Channel::Stable,
            checked_at_ms: Some(MINUTE),
            update: release("1.2.0"),
        })
    );
    let downloading: Vec<(u64, Option<u64>)> = rig
        .seen
        .views()
        .iter()
        .filter_map(|view| match view {
            UpdateView::Downloading {
                received_bytes,
                total_bytes,
                ..
            } => Some((*received_bytes, *total_bytes)),
            _ => None,
        })
        .collect();
    assert_eq!(
        downloading,
        [
            (0, None),
            (10, Some(100)),
            (20, Some(100)),
            (29, Some(100)),
            (100, Some(100))
        ]
    );
    assert_eq!(
        rig.seen.states(),
        [
            "checking",
            "available",
            "downloading",
            "downloading",
            "downloading",
            "downloading",
            "downloading",
            "ready"
        ]
    );
    assert_eq!(*locked(&rig.seen.announced), ["1.2.0"]);
    // Di nuovo «Download» non ha nulla da scaricare: il pacchetto è pronto.
    assert_eq!(rig.controller.download(), Ok(rig.controller.current()));
    assert_eq!(rig.calls().len(), 2);
    rig.clean_up();
}

#[test]
fn the_progress_without_a_known_size_moves_every_megabyte() {
    let mut script = Script::default();
    script.finds("1.2.0");
    let rig = rig(script, true);
    {
        let mut script = rig.script();
        script.progress = vec![
            (0, None),
            (500_000, None),
            (1_048_576, None),
            (1_500_000, None),
            (2_097_152, None),
        ];
        script.download = Some(Ok(b"pacchetto".to_vec()));
    }
    assert_eq!(
        state(&rig.check(Origin::Automatic, MINUTE).expect("controllo")),
        "ready"
    );
    let received: Vec<u64> = rig
        .seen
        .views()
        .iter()
        .filter_map(|view| match view {
            UpdateView::Downloading { received_bytes, .. } => Some(*received_bytes),
            _ => None,
        })
        .collect();
    // L'inizio, il primo MiB e il secondo: le letture in mezzo non cambiano
    // la vista.
    assert_eq!(received, [0, 1_048_576, 2_097_152]);
    rig.clean_up();
}

#[test]
fn with_the_download_automatic_a_found_update_is_downloaded_right_away() {
    let rig = rig(ready("1.2.0"), true);
    let view = rig.check(Origin::Automatic, MINUTE).expect("controllo");
    assert_eq!(state(&view), "ready");
    assert_eq!(rig.calls(), ["check Stable", "download 1.2.0"]);
    assert_eq!(rig.seen.states(), ["checking", "downloading", "ready"]);
    assert_eq!(*locked(&rig.seen.announced), ["1.2.0"]);
    assert_eq!(rig.store.current().pending_update.as_deref(), Some("1.2.0"));
    assert_eq!(
        rig.store.current().announced_update.as_deref(),
        Some("1.2.0")
    );
    rig.clean_up();
}

#[test]
fn a_ready_package_stays_ready_and_is_announced_once() {
    let mut script = ready("1.2.0");
    script.finds_nothing();
    script.finds("1.1.0");
    script.finds("1.2.0");
    script.finds("9.0.0");
    script.download = Some(Ok(b"pacchetto nuovo".to_vec()));
    let rig = rig(script, true);

    // Pronto.
    rig.check(Origin::Manual, MINUTE).expect("controllo");
    assert_eq!(state(&rig.controller.current()), "ready");
    // Un controllo che non trova nulla non lo porta via.
    let view = rig.check(Origin::Manual, 2 * MINUTE).expect("controllo");
    assert_eq!(
        view,
        UpdateView::Ready {
            current_version: crate::VERSION.to_owned(),
            channel: Channel::Stable,
            checked_at_ms: Some(2 * MINUTE),
            update: release("1.2.0"),
        }
    );
    // Uno che trova una versione meno nuova nemmeno: 1.1.0 non sostituisce 1.2.0.
    rig.check(Origin::Manual, 3 * MINUTE).expect("controllo");
    assert_eq!(state(&rig.controller.current()), "ready");
    assert_eq!(
        rig.calls(),
        [
            "check Stable",
            "download 1.2.0",
            "check Stable",
            "check Stable"
        ]
    );
    // Lo stesso: nessun download.
    rig.check(Origin::Manual, 4 * MINUTE).expect("controllo");
    assert_eq!(rig.calls().len(), 5);
    // Uno più nuovo sì: si scarica e si annuncia, una volta per versione.
    assert_eq!(
        state(&rig.check(Origin::Manual, 5 * MINUTE).expect("controllo")),
        "ready"
    );
    assert_eq!(rig.calls()[5..], ["check Stable", "download 9.0.0"]);
    assert_eq!(*locked(&rig.seen.announced), ["1.2.0", "9.0.0"]);
    assert_eq!(
        rig.controller.current(),
        UpdateView::Ready {
            current_version: crate::VERSION.to_owned(),
            channel: Channel::Stable,
            checked_at_ms: Some(5 * MINUTE),
            update: release("9.0.0"),
        }
    );
    assert_eq!(rig.store.current().pending_update.as_deref(), Some("9.0.0"));
    rig.clean_up();
}

#[test]
fn an_automatic_check_that_fails_shows_nothing_and_a_manual_one_shows_the_error() {
    let mut script = Script::default();
    script.fails_with(Kind::Network, "connection refused");
    script.fails_with(Kind::Network, "connection refused");
    script.fails_with(
        Kind::Unsupported,
        "the platform `darwin-aarch64-app` was not found",
    );
    let rig = rig(script, true);
    let before = rig.controller.current();

    // Automatico: la vista torna com'era, senza errore; la data non si scrive.
    let error = rig.check(Origin::Automatic, MINUTE).expect_err("fallito");
    assert_eq!(error, failed(Kind::Network, "connection refused"));
    assert_eq!(kind(&error), Kind::Network);
    assert_eq!(rig.seen.states(), ["checking", "idle"]);
    assert_eq!(rig.controller.current(), before);
    assert_eq!(rig.store.current().last_update_check, None);
    assert_eq!(rig.store.current().pending_update, None);
    // Dopo un'ora si riprova, non dopo ventiquattro.
    assert_eq!(
        rig.controller.next_delay(0, MINUTE + 5 * SECOND),
        Some(Duration::from_millis(3_600_000 - 5_000))
    );

    // A mano: l'errore si mostra, con la categoria e la data di prima.
    rig.check(Origin::Manual, 2 * MINUTE).expect_err("fallito");
    assert_eq!(
        rig.controller.current(),
        UpdateView::Error {
            current_version: crate::VERSION.to_owned(),
            channel: Channel::Stable,
            checked_at_ms: None,
            kind: Kind::Network,
            message: "connection refused".to_owned(),
            next: None,
        }
    );
    assert_eq!(rig.seen.states(), ["checking", "idle", "checking", "error"]);
    // Un altro genere di fallimento ha la sua categoria.
    rig.check(Origin::Manual, 3 * MINUTE).expect_err("fallito");
    assert!(matches!(
        rig.controller.current(),
        UpdateView::Error {
            kind: Kind::Unsupported,
            next: None,
            ..
        }
    ));
    rig.clean_up();
}

#[test]
fn a_download_that_fails_leaves_the_update_to_download_again() {
    // Automatico: il pacchetto non è arrivato, ma l'aggiornamento c'è — la riga
    // lo offre —, e la data del controllo non si scrive: si riprova presto.
    let mut script = ready("1.2.0");
    script.download = Some(Err(failed(Kind::Network, "connection reset")));
    let rig = rig(script, true);
    let error = rig
        .check(Origin::Automatic, MINUTE)
        .expect_err("download fallito");
    assert_eq!(kind(&error), Kind::Network);
    assert_eq!(state(&rig.controller.current()), "available");
    assert!(locked(&rig.seen.announced).is_empty());
    assert_eq!(rig.store.current().last_update_check, None);
    assert_eq!(rig.store.current().pending_update.as_deref(), Some("1.2.0"));
    assert_eq!(
        rig.controller.next_delay(0, MINUTE + 1),
        Some(Duration::from_millis(3_600_000 - 1))
    );

    // A mano: l'errore si mostra e si offre «Download» di nuovo.
    rig.script().download = Some(Err(failed(Kind::Unverified, "invalid signature")));
    let error = rig.controller.download().expect_err("download fallito");
    assert_eq!(kind(&error), Kind::Unverified);
    assert_eq!(
        rig.controller.current(),
        UpdateView::Error {
            current_version: crate::VERSION.to_owned(),
            channel: Channel::Stable,
            checked_at_ms: Some(MINUTE),
            kind: Kind::Unverified,
            message: "invalid signature".to_owned(),
            next: Some(Next::Download {
                update: release("1.2.0")
            }),
        }
    );
    // Il tentativo riuscito porta al pacchetto pronto.
    rig.script().download = Some(Ok(b"pacchetto".to_vec()));
    assert_eq!(
        state(&rig.controller.download().expect("download")),
        "ready"
    );
    assert_eq!(
        rig.calls(),
        [
            "check Stable",
            "download 1.2.0",
            "download 1.2.0",
            "download 1.2.0"
        ]
    );
    assert_eq!(*locked(&rig.seen.announced), ["1.2.0"]);
    rig.clean_up();
}

#[test]
fn the_channel_of_the_preferences_decides_the_manifest() {
    let mut script = ready("1.2.0");
    script.finds("1.2.0-beta.1");
    let rig = rig(script, true);
    rig.check(Origin::Manual, MINUTE).expect("controllo");
    // Si cambia canale nelle preferenze: il controllo segue il canale nuovo, e
    // una Beta meno nuova di un pacchetto pronto — una pre-rilascio della
    // stessa versione — non lo sostituisce.
    let mut settings = rig.store.current();
    settings.updates.channel = Channel::Beta;
    rig.store.replace(settings);
    assert_eq!(
        state(&rig.check(Origin::Manual, 2 * MINUTE).expect("controllo")),
        "ready"
    );
    assert_eq!(
        rig.calls(),
        ["check Stable", "download 1.2.0", "check Beta"]
    );
    assert_eq!(
        rig.controller.current(),
        UpdateView::Ready {
            current_version: crate::VERSION.to_owned(),
            channel: Channel::Beta,
            checked_at_ms: Some(2 * MINUTE),
            update: release("1.2.0"),
        }
    );
    rig.clean_up();
}

#[test]
fn installing_with_the_daemon_running_stops_it_remembers_it_and_restarts() {
    let rig = rig(ready("1.2.0"), true);
    assert_eq!(
        state(&rig.check(Origin::Manual, MINUTE).expect("controllo")),
        "ready"
    );
    let mut daemon = FakeDaemon {
        occupied: true,
        ..FakeDaemon::default()
    };
    // Il segnaposto dice ciò che il riavvio deve sapere.
    assert_eq!(
        state(
            &rig.controller
                .install(&mut daemon, &rig.directory)
                .expect("installazione")
        ),
        "installing"
    );
    assert_eq!(daemon.calls(), ["occupied", "stop"]);
    assert_eq!(
        rig.calls(),
        ["check Stable", "download 1.2.0", "install 1.2.0", "restart"]
    );
    assert_eq!(
        placeholder(&rig.directory),
        Some(pending::Pending {
            schema_version: pending::SCHEMA_VERSION,
            version: "1.2.0".to_owned(),
            restart_daemon: true,
        })
    );
    assert_eq!(
        rig.controller.current(),
        UpdateView::Installing {
            current_version: crate::VERSION.to_owned(),
            channel: Channel::Stable,
            checked_at_ms: Some(MINUTE),
            update: release("1.2.0"),
        }
    );
    rig.clean_up();
}

#[test]
fn installing_with_the_daemon_stopped_never_touches_it() {
    let rig = rig(ready("1.2.0"), true);
    rig.check(Origin::Manual, MINUTE).expect("controllo");
    let mut daemon = FakeDaemon::default();
    assert_eq!(
        state(
            &rig.controller
                .install(&mut daemon, &rig.directory)
                .expect("installazione")
        ),
        "installing"
    );
    assert_eq!(daemon.calls(), ["occupied"]);
    assert_eq!(
        placeholder(&rig.directory),
        Some(pending::Pending {
            schema_version: pending::SCHEMA_VERSION,
            version: "1.2.0".to_owned(),
            restart_daemon: false,
        })
    );
    rig.clean_up();
}

#[test]
fn a_daemon_that_does_not_stop_stops_the_update_before_anything_is_written() {
    let mut script = ready("1.2.0");
    script.install = Some(Err(failed(Kind::InstallFailed, "should not be called")));
    let rig = rig(script, true);
    rig.check(Origin::Manual, MINUTE).expect("controllo");
    let mut daemon = FakeDaemon {
        occupied: true,
        stop_fails: true,
        ..FakeDaemon::default()
    };
    let error = rig
        .controller
        .install(&mut daemon, &rig.directory)
        .expect_err("il daemon non si ferma");
    assert_eq!(kind(&error), Kind::DaemonNotStopped);
    assert_eq!(daemon.calls(), ["occupied", "stop"]);
    // Né installazione, né segnaposto: il daemon resta com'è.
    assert_eq!(rig.calls(), ["check Stable", "download 1.2.0"]);
    assert!(!pending::path(&rig.directory).exists());
    // Il pacchetto è ancora pronto, e la vista lo dice con l'errore.
    assert_eq!(
        rig.controller.current(),
        UpdateView::Error {
            current_version: crate::VERSION.to_owned(),
            channel: Channel::Stable,
            checked_at_ms: Some(MINUTE),
            kind: Kind::DaemonNotStopped,
            message: "15 s".to_owned(),
            next: Some(Next::Install {
                update: release("1.2.0")
            }),
        }
    );
    rig.clean_up();
}

#[test]
fn an_installation_that_fails_takes_the_placeholder_away_and_restarts_the_daemon() {
    let mut script = ready("1.2.0");
    script.install = Some(Err(failed(Kind::InstallFailed, "permission denied")));
    script.restart = Some(Err(Error::internal("should not be called")));
    let rig = rig(script, true);
    rig.check(Origin::Manual, MINUTE).expect("controllo");
    let mut daemon = FakeDaemon {
        occupied: true,
        ..FakeDaemon::default()
    };
    let error = rig
        .controller
        .install(&mut daemon, &rig.directory)
        .expect_err("installazione fallita");
    assert_eq!(kind(&error), Kind::InstallFailed);
    // Fermato, scritto, installato — e fallito: via il segnaposto, il daemon
    // torna acceso, e non si riavvia.
    assert_eq!(daemon.calls(), ["occupied", "stop", "start"]);
    assert_eq!(
        rig.calls(),
        ["check Stable", "download 1.2.0", "install 1.2.0"]
    );
    assert!(placeholder(&rig.directory).is_none());
    assert_eq!(
        rig.controller.current(),
        UpdateView::Error {
            current_version: crate::VERSION.to_owned(),
            channel: Channel::Stable,
            checked_at_ms: Some(MINUTE),
            kind: Kind::InstallFailed,
            message: "permission denied".to_owned(),
            next: Some(Next::Install {
                update: release("1.2.0")
            }),
        }
    );
    // Un altro tentativo riparte dal pacchetto, che è ancora pronto.
    rig.script().install = Some(Ok(()));
    rig.script().restart = Some(Ok(()));
    assert_eq!(
        state(
            &rig.controller
                .install(&mut daemon, &rig.directory)
                .expect("installazione")
        ),
        "installing"
    );
    assert_eq!(
        daemon.calls(),
        ["occupied", "stop", "start", "occupied", "stop"]
    );
    assert!(placeholder(&rig.directory).is_some());
    rig.clean_up();
}

#[test]
fn a_placeholder_that_cannot_be_written_stops_before_installing() {
    let rig = rig(ready("1.2.0"), true);
    rig.check(Origin::Manual, MINUTE).expect("controllo");
    // La cartella di configurazione non si può usare: al suo posto un file.
    let blocked = rig.directory.join("blocked");
    std::fs::write(&blocked, b"non una cartella").expect("file al posto della cartella");
    let config = blocked.join("config");
    let mut daemon = FakeDaemon {
        occupied: true,
        ..FakeDaemon::default()
    };
    let error = rig
        .controller
        .install(&mut daemon, &config)
        .expect_err("segnaposto non scritto");
    assert_eq!(kind(&error), Kind::InstallFailed);
    // Niente installazione senza il segnaposto, e il daemon torna acceso.
    assert_eq!(daemon.calls(), ["occupied", "stop", "start"]);
    assert_eq!(rig.calls(), ["check Stable", "download 1.2.0"]);
    rig.clean_up();
}

#[test]
fn a_restart_that_does_not_happen_leaves_the_placeholder_for_the_next_launch() {
    let mut script = ready("1.2.0");
    script.restart = Some(Err(Error::internal("exit request refused")));
    let rig = rig(script, true);
    rig.check(Origin::Manual, MINUTE).expect("controllo");
    let mut daemon = FakeDaemon::default();
    let error = rig
        .controller
        .install(&mut daemon, &rig.directory)
        .expect_err("riavvio fallito");
    assert_eq!(kind(&error), Kind::Internal);
    assert_eq!(daemon.calls(), ["occupied"]);
    // Il pacchetto nuovo è al suo posto: il segnaposto resta, e l'avvio che
    // seguirà lo trova.
    assert_eq!(
        placeholder(&rig.directory),
        Some(pending::Pending {
            schema_version: pending::SCHEMA_VERSION,
            version: "1.2.0".to_owned(),
            restart_daemon: false,
        })
    );
    rig.clean_up();
}

#[test]
fn a_daemon_that_cannot_be_brought_back_is_reported_on_the_standard_error() {
    let mut script = ready("1.2.0");
    script.install = Some(Err(failed(Kind::InstallFailed, "permission denied")));
    let rig = rig(script, true);
    rig.check(Origin::Manual, MINUTE).expect("controllo");
    let mut daemon = FakeDaemon {
        occupied: true,
        start_fails: true,
        ..FakeDaemon::default()
    };
    let error = rig
        .controller
        .install(&mut daemon, &rig.directory)
        .expect_err("installazione fallita");
    // L'errore resta quello dell'installazione; che il daemon non riparta lo
    // dice lo standard error, e la vista del daemon il suo stato.
    assert_eq!(kind(&error), Kind::InstallFailed);
    assert_eq!(daemon.calls(), ["occupied", "stop", "start"]);
    assert!(placeholder(&rig.directory).is_none());
    rig.clean_up();
}

#[test]
fn installing_without_a_ready_package_does_nothing() {
    let rig = rig(Script::default(), true);
    let mut daemon = FakeDaemon {
        occupied: true,
        ..FakeDaemon::default()
    };
    assert_eq!(
        rig.controller.install(&mut daemon, &rig.directory),
        Ok(rig.controller.current())
    );
    assert!(daemon.calls().is_empty());
    assert!(rig.calls().is_empty());
    assert!(!pending::path(&rig.directory).exists());
    rig.clean_up();
}

#[test]
fn the_errors_of_the_plugin_take_their_category() {
    use backend::Phase;
    use backend::classify;
    use tauri_plugin_updater::Error as Updater;

    let io = || Updater::Io(std::io::Error::other("disk full"));
    let cases: Vec<(Updater, Kind)> = vec![
        (Updater::Network("timed out".to_owned()), Kind::Network),
        (Updater::ReleaseNotFound, Kind::Network),
        (
            Updater::Serialization(
                serde_json::from_str::<serde_json::Value>("{").expect_err("non JSON"),
            ),
            Kind::Network,
        ),
        (
            Updater::TargetNotFound("darwin-aarch64-app".to_owned()),
            Kind::Unsupported,
        ),
        (
            Updater::TargetsNotFound(vec!["darwin-aarch64-app".to_owned()]),
            Kind::Unsupported,
        ),
        (Updater::UnsupportedArch, Kind::Unsupported),
        (Updater::UnsupportedOs, Kind::Unsupported),
        (Updater::MissingSignedVersion, Kind::Unverified),
        (
            Updater::SignedVersionMismatch {
                signed: "1.2.0".to_owned(),
                announced: "9.9.9".to_owned(),
            },
            Kind::Unverified,
        ),
        (Updater::SignatureUtf8("////".to_owned()), Kind::Unverified),
        (Updater::AuthenticationFailed, Kind::Authentication),
        (Updater::DebInstallFailed, Kind::InstallFailed),
        (Updater::PackageInstallFailed, Kind::InstallFailed),
        (Updater::InvalidUpdaterFormat, Kind::InstallFailed),
        (Updater::TempDirNotFound, Kind::InstallFailed),
        (Updater::TempDirNotOnSameMountPoint, Kind::InstallFailed),
        (Updater::BinaryNotFoundInArchive, Kind::InstallFailed),
        (Updater::FailedToDetermineExtractPath, Kind::InstallFailed),
        (
            Updater::PreviousAppNotRestored(PathBuf::from("/Users/a/Totum (previous version).app")),
            Kind::InstallFailed,
        ),
        (Updater::EmptyEndpoints, Kind::Internal),
        (Updater::FormatDate, Kind::Internal),
    ];
    for (error, expected) in cases {
        for phase in [Phase::Check, Phase::Download, Phase::Install] {
            let classified = classify(&error, phase);
            assert_eq!(kind(&classified), expected, "{error:?} in {phase:?}");
            // Il testo tecnico del plugin resta come dettaglio.
            assert_eq!(
                classified,
                Error::Failed {
                    kind: expected,
                    message: error.to_string(),
                }
            );
        }
    }
    // Un errore di I/O mentre installa è l'installazione fallita; prima è un
    // guasto dell'applicazione.
    for phase in [Phase::Check, Phase::Download] {
        assert_eq!(kind(&classify(&io(), phase)), Kind::Internal);
    }
    assert_eq!(kind(&classify(&io(), Phase::Install)), Kind::InstallFailed);
    // La firma che non porta la versione annunciata dice quali sono.
    let tampered = classify(
        &Updater::SignedVersionMismatch {
            signed: "1.2.0".to_owned(),
            announced: "9.9.9".to_owned(),
        },
        Phase::Download,
    );
    assert_eq!(kind(&tampered), Kind::Unverified);
    let message = match tampered {
        Error::Failed { message, .. } => message,
    };
    assert!(
        message.starts_with("The update was signed for version 1.2.0"),
        "{message}"
    );
}

#[test]
fn the_views_speak_camel_case_with_the_state_as_tag() {
    let version = crate::VERSION.to_owned();
    for (view, json) in [
        (
            UpdateView::Unavailable {
                reason: Unavailable::NotInstalled,
                current_version: version.clone(),
            },
            json!({ "state": "unavailable", "reason": "notInstalled", "currentVersion": version.clone() }),
        ),
        (
            UpdateView::Idle {
                current_version: version.clone(),
                channel: Channel::Stable,
                checked_at_ms: None,
            },
            json!({ "state": "idle", "currentVersion": version, "channel": "stable", "checkedAtMs": null }),
        ),
        (
            UpdateView::Checking {
                current_version: version.clone(),
                channel: Channel::Beta,
                checked_at_ms: Some(5),
            },
            json!({ "state": "checking", "currentVersion": version, "channel": "beta", "checkedAtMs": 5 }),
        ),
        (
            UpdateView::Available {
                current_version: version.clone(),
                channel: Channel::Stable,
                checked_at_ms: None,
                update: Release {
                    version: "1.2.0".to_owned(),
                    date: None,
                },
            },
            json!({ "state": "available", "currentVersion": version, "channel": "stable", "checkedAtMs": null, "update": { "version": "1.2.0", "date": null } }),
        ),
        (
            UpdateView::Downloading {
                current_version: version.clone(),
                channel: Channel::Stable,
                checked_at_ms: None,
                update: release("1.2.0"),
                received_bytes: 50,
                total_bytes: Some(100),
            },
            json!({ "state": "downloading", "currentVersion": version, "channel": "stable", "checkedAtMs": null, "update": { "version": "1.2.0", "date": "2026-12-19T10:00:00Z" }, "receivedBytes": 50, "totalBytes": 100 }),
        ),
        (
            UpdateView::Installing {
                current_version: version.clone(),
                channel: Channel::Stable,
                checked_at_ms: None,
                update: release("1.2.0"),
            },
            json!({ "state": "installing", "currentVersion": version, "channel": "stable", "checkedAtMs": null, "update": { "version": "1.2.0", "date": "2026-12-19T10:00:00Z" } }),
        ),
        (
            UpdateView::Error {
                current_version: version.clone(),
                channel: Channel::Stable,
                checked_at_ms: Some(5),
                kind: Kind::DaemonNotStopped,
                message: "still running".to_owned(),
                next: Some(Next::Install {
                    update: release("1.2.0"),
                }),
            },
            json!({ "state": "error", "currentVersion": version, "channel": "stable", "checkedAtMs": 5, "kind": "daemonNotStopped", "message": "still running", "next": { "action": "install", "update": { "version": "1.2.0", "date": "2026-12-19T10:00:00Z" } } }),
        ),
    ] {
        assert_eq!(serde_json::to_value(&view).expect("serializzabile"), json);
    }
    // Senza nulla da rifare, `next` è `null`; le categorie nel loro nome.
    let error = UpdateView::Error {
        current_version: "0.1.0".to_owned(),
        channel: Channel::Stable,
        checked_at_ms: None,
        kind: Kind::Unverified,
        message: String::new(),
        next: None,
    };
    assert_eq!(
        serde_json::to_value(&error).expect("serializzabile")["next"],
        serde_json::Value::Null
    );
    for (kind, name) in [
        (Kind::Network, "network"),
        (Kind::Unverified, "unverified"),
        (Kind::DaemonNotStopped, "daemonNotStopped"),
        (Kind::InstallFailed, "installFailed"),
        (Kind::Authentication, "authentication"),
        (Kind::Unsupported, "unsupported"),
        (Kind::Internal, "internal"),
    ] {
        assert_eq!(serde_json::to_value(kind).expect("serializzabile"), name);
    }
}

#[test]
fn the_manifests_are_those_of_the_release_scripts_and_of_the_package() {
    // Gli stessi indirizzi di `scripts/lib/release-manifest.mjs`, che li
    // compone dalla repository, dal ramo e dal file del canale: due costanti
    // che si separano sarebbero un canale che non trova nulla.
    let scripts = include_str!("../../../scripts/lib/release-manifest.mjs");
    let between = |from: &str, to: &str| {
        scripts
            .split_once(from)
            .and_then(|(_, rest)| rest.split_once(to))
            .map(|(found, _)| found.to_owned())
            .unwrap_or_else(|| panic!("{scripts} non contiene {from}"))
    };
    let repository = between("export const REPOSITORY = \"", "\";");
    let branch = between("export const MANIFEST_BRANCH = \"", "\";");
    let files = between("CHANNEL_FILES = Object.freeze({ ", " })");
    for channel in [Channel::Stable, Channel::Beta] {
        let name = format!("{channel:?}").to_lowercase();
        let (file, _) = files
            .split_once(&format!("{name}: \""))
            .and_then(|(_, rest)| rest.split_once('"'))
            .unwrap_or_else(|| panic!("{files} non ha il file di {name}"));
        assert!(file.ends_with(".json"), "{file}");
        // Il modello, fra apici inversi, nella riga che lo scrive.
        let line = scripts
            .lines()
            .find(|line| line.contains("raw.githubusercontent.com"))
            .expect("il modello dell'indirizzo");
        let template = line.split('`').nth(1).expect("fra apici inversi");
        assert!(
            template.starts_with("https://raw.githubusercontent.com/"),
            "{template}"
        );
        let address = template
            .replace("${REPOSITORY}", &repository)
            .replace("${MANIFEST_BRANCH}", &branch)
            .replace("${CHANNEL_FILES[channel]}", file);
        assert_eq!(channel.manifest(), address);
        assert!(address.starts_with("https://"));
        assert!(address.ends_with(".json"));
    }
    // Il ripiego della configurazione è Stable, la firma deve portare la
    // versione e l'installer di Windows è passivo.
    let config: serde_json::Value = serde_json::from_str(include_str!("../../tauri.conf.json"))
        .expect("tauri.conf.json valido");
    assert_eq!(
        config["plugins"]["updater"]["endpoints"],
        json!([Channel::Stable.manifest()])
    );
    assert_eq!(
        config["plugins"]["updater"]["requireSignedVersion"],
        json!(true)
    );
    assert_eq!(
        config["plugins"]["updater"]["windows"]["installMode"],
        json!("passive")
    );
    // La configurazione del plugin è quella che il plugin legge: la sua
    // `Config` la deserializza da qui, con il ripiego in HTTPS.
    let plugin: tauri_plugin_updater::Config =
        serde_json::from_value(config["plugins"]["updater"].clone())
            .expect("la configurazione dell'updater è valida per il plugin");
    assert!(plugin.require_signed_version);
    // La chiave pubblica del repository, letta come la legge l'applicazione:
    // nel repository è vuota finché il proprietario non la genera — e allora
    // non si controlla.
    let plugins: tauri::utils::config::PluginConfig =
        serde_json::from_value(config["plugins"].clone()).expect("i plugin di Tauri");
    assert_eq!(super::pubkey(&plugins), "");
    assert_eq!(
        Unavailable::reason(Location::Installed, &super::pubkey(&plugins)),
        Some(Unavailable::NoKey)
    );
    // Senza la sezione, senza la chiave o con spazi soltanto: la stessa cosa.
    for plugins in [
        serde_json::json!({}),
        serde_json::json!({ "updater": {} }),
        serde_json::json!({ "updater": { "pubkey": "  " } }),
        serde_json::json!({ "altro": { "pubkey": "chiave" } }),
    ] {
        let typed: tauri::utils::config::PluginConfig =
            serde_json::from_value(plugins.clone()).expect("i plugin di Tauri");
        assert_eq!(
            Unavailable::reason(Location::Installed, &super::pubkey(&typed)),
            Some(Unavailable::NoKey),
            "{plugins}"
        );
    }
    // Con una chiave si controlla.
    let with_key: tauri::utils::config::PluginConfig = serde_json::from_value(serde_json::json!({
        "updater": { "pubkey": "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6" }
    }))
    .expect("i plugin di Tauri");
    assert_eq!(
        Unavailable::reason(Location::Installed, &super::pubkey(&with_key)),
        None
    );
    // Il canale si legge dal documento nel suo nome.
    assert_eq!(
        serde_json::to_value(Channel::Beta).expect("serializzabile"),
        "beta"
    );
    assert_eq!(
        serde_json::from_value::<Channel>(json!("stable")).expect("letto"),
        Channel::Stable
    );
    assert!(serde_json::from_value::<Channel>(json!("nightly")).is_err());
}

#[test]
fn the_scheduler_checks_at_once_when_an_update_was_left_to_install() {
    // Il documento ricorda un aggiornamento trovato e non installato: il thread
    // controlla subito, senza attendere i trenta secondi.
    let directory = scratch();
    let store = store_at(&directory);
    store.replace(Settings {
        pending_update: Some("1.2.0".to_owned()),
        last_update_check: Some(1_000_000_000_000),
        ..Settings::default()
    });
    let seen = Arc::new(Seen::default());
    let backend = Fake::scripted(ready("1.2.0"));
    let controller = Arc::new(Controller::new(backend.clone(), store, None, seen.hooks()));
    assert_eq!(controller.next_delay(0, 5_000), Some(Duration::ZERO));
    let scheduler = controller.spawn_scheduler(0).expect("il thread parte");
    let deadline = Instant::now() + Duration::from_secs(10);
    while backend.script().log.is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    controller.halt();
    assert!(scheduler.join().is_ok(), "il thread finisce con halt");
    assert_eq!(
        backend.script().log.clone(),
        ["check Stable", "download 1.2.0"]
    );
    // Dopo: il ritmo di sempre, non un controllo per ogni risveglio.
    let now = crate::now_ms();
    assert!(controller.next_delay(0, now).unwrap_or_default() > Duration::from_secs(3_600));
    assert_eq!(*locked(&seen.announced), ["1.2.0"]);
    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn a_scheduler_that_fails_keeps_the_rhythm_and_stops_at_halt() {
    let directory = scratch();
    let mut script = Script::default();
    script.fails_with(Kind::Network, "offline");
    let seen = Arc::new(Seen::default());
    let backend = Fake::scripted(script);
    let controller = Arc::new(Controller::new(
        backend.clone(),
        store_at(&directory),
        None,
        seen.hooks(),
    ));
    // Nessun controllo da tempo: trenta secondi dall'avvio, che qui sono passati.
    assert_eq!(controller.next_delay(0, 60 * SECOND), Some(Duration::ZERO));
    let scheduler = controller.spawn_scheduler(0).expect("il thread parte");
    let deadline = Instant::now() + Duration::from_secs(10);
    while backend.script().log.is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    controller.halt();
    assert!(scheduler.join().is_ok());
    // Un controllo solo — fallito, senza vista d'errore — e l'attesa breve.
    assert_eq!(backend.script().log.clone(), ["check Stable"]);
    assert_eq!(seen.states(), ["checking", "idle"]);
    let now = crate::now_ms();
    let delay = controller.next_delay(0, now).expect("un altro controllo");
    assert!(delay <= Duration::from_secs(3_600), "{delay:?}");
    assert!(delay > Duration::from_secs(3_500), "{delay:?}");
    let _ = std::fs::remove_dir_all(&directory);
}
