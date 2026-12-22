//! L'identificativo di build del daemon (AD-072): l'applicazione e il daemon
//! si riconoscono.
//!
//! Sostituire l'applicazione in Applicazioni lascia acceso il daemon del
//! pacchetto vecchio, che nessuno ferma: due build diverse parlano sul canale
//! amministrativo e la finestra di pairing mostra codici di un daemon che non
//! è quello del pacchetto. Il daemon riporta nello `statusReport`
//! l'identificativo di build — l'impronta SHA-256 del suo eseguibile,
//! calcolata con [`totum_daemon::admin::build_id_of`] — e l'applicazione
//! calcola la stessa impronta del `totum-daemon` che avvierebbe (DA2): la
//! variabile `TOTUM_DAEMON_BIN` in sviluppo, il file accanto all'eseguibile in
//! produzione. Un solo modo di calcolarlo, nei due processi.
//!
//! [`decide`] è la regola, pura: a ogni osservazione in cui il daemon risponde
//! con un identificativo diverso da quello del pacchetto lo si ferma e lo si
//! riavvia dal pacchetto, una volta per identificativo — se dopo il riavvio
//! risponde ancora con quello, non si riprova all'infinito —; con una cerimonia
//! di pairing in corso si aspetta che finisca, e la si riconoserva. Chi non
//! dichiara l'identificativo — un daemon più vecchio, un pacchetto senza il
//! binario — non dice nulla, e nulla si tocca. [`Check`] è lo stato che ricorda
//! quali identificativi sono già stati sostituiti e se una riconservazione è
//! già in corso; [`supervise`] è ciò che il processo fa a ogni cambiamento
//! della vista del daemon e alla fine di una finestra di pairing.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};

use tauri::{AppHandle, Manager};

use crate::daemon::DaemonView;
use crate::pairing;

/// Che cosa fare del daemon in esecuzione, confrontato col pacchetto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Nulla da fare: stesso identificativo, oppure nulla da confrontare.
    Leave,
    /// Il daemon in esecuzione è di un'altra build e nessuna cerimonia è in
    /// corso: lo si ferma e lo si riavvia dal pacchetto.
    Restart,
    /// Un'altra build, ma una cerimonia di pairing è in corso: si aspetta che
    /// finischi — interromperla farebbe perdere l'esito al telefono.
    Wait,
}

/// La decisione per un daemon che risponde con `daemon`, confrontato con
/// l'identificativo `bundle` del pacchetto. `replaced` dice che quel
/// identificativo è già stato sostituito una volta; `ceremony` che il daemon
/// ha una finestra di pairing viva.
///
/// Un daemon che non riporta alcun identificativo è di prima di AD-072, quindi
/// certamente di un'altra build: è il caso dell'aggiornamento, e va
/// sostituito come uno diverso. Senza l'identificativo del pacchetto invece
/// non si può confrontare nulla.
pub fn decide(
    daemon: Option<&str>,
    bundle: Option<&str>,
    replaced: bool,
    ceremony: bool,
) -> Decision {
    let Some(bundle) = bundle else {
        return Decision::Leave;
    };
    if daemon == Some(bundle) || replaced {
        return Decision::Leave;
    }
    if ceremony {
        Decision::Wait
    } else {
        Decision::Restart
    }
}

/// L'identificativo del `totum-daemon` del pacchetto di questa applicazione:
/// l'impronta del binario che DA2 avvierebbe, letta una volta all'avvio.
/// `None` se il binario manca o non si legge: allora non si può sapere.
pub fn bundled() -> Option<String> {
    let binary = crate::daemon::daemon_binary().ok()?;
    totum_daemon::admin::build_id_of(&binary).ok()
}

/// La chiave con cui si ricorda di aver già sostituito un daemon senza
/// identificativo: se anche quello ripartito non ne riporta, non si ritenta
/// all'infinito.
const LEGACY: &str = "";

/// Ciò che il processo ricorda fra un controllo e l'altro.
#[derive(Debug, Default)]
pub struct Check {
    bundle: Option<String>,
    /// Gli identificativi già sostituiti in questa esecuzione.
    replaced: BTreeSet<String>,
    /// Una riconservazione è già in corso: non ne parte un'altra.
    waiting: bool,
}

impl Check {
    /// Con l'identificativo del pacchetto, letto all'avvio.
    pub fn new(bundle: Option<String>) -> Self {
        Self {
            bundle,
            replaced: BTreeSet::new(),
            waiting: false,
        }
    }

    /// L'identificativo del pacchetto, se noto.
    pub fn bundle(&self) -> Option<&str> {
        self.bundle.as_deref()
    }

    /// La decisione per la vista corrente; `ceremony` dice se il daemon ha
    /// una finestra di pairing viva.
    pub fn decision(&self, view: &DaemonView, ceremony: bool) -> Decision {
        let DaemonView::Running { build_id, .. } = view else {
            return Decision::Leave;
        };
        decide(
            build_id.as_deref(),
            self.bundle.as_deref(),
            self.replaced
                .contains(build_id.as_deref().unwrap_or(LEGACY)),
            ceremony,
        )
    }

    /// L'identificativo è stato sostituito: non si ritenta.
    pub fn replaced(&mut self, id: &str) {
        self.replaced.insert(id.to_owned());
    }

    /// Prende il posto della riconservazione: vero se nessun'altra era in
    /// corso. Chi lo ottiene la farà, fra [`RECHECK`] e la fine della
    /// cerimonia; chi non lo ottiene non fa nulla.
    pub fn claim_recheck(&mut self) -> bool {
        if self.waiting {
            return false;
        }
        self.waiting = true;
        true
    }

    /// La riconservazione è avvenuta: una nuova può essere chiesta.
    pub fn rechecked(&mut self) {
        self.waiting = false;
    }
}

/// Quanto aspetta la riconservazione di un daemon lasciato acceso perché una
/// cerimonia era in corso: la finestra dura due minuti, e una riconservazione
/// ogni tanto non costa nulla.
pub const RECHECK: std::time::Duration = std::time::Duration::from_secs(15);

/// Lo stato dell'identificativo di build, condiviso fra i thread.
pub type Shared = Arc<Mutex<Check>>;

/// Lo stato nuovo da dare a Tauri, con l'identificativo del pacchetto letto
/// una volta.
pub fn shared() -> Shared {
    Arc::new(Mutex::new(Check::new(bundled())))
}

/// Controlla il daemon in esecuzione contro il pacchetto (AD-072): sul thread
/// di chi la chiama, con uno scambio sul canale per sapere se una finestra di
/// pairing è viva. È chiamata a ogni cambiamento della vista del daemon —
/// l'avvio e ogni volta che il daemon torna a rispondere — e quando una
/// finestra di pairing si conclude; con una cerimonia in corso una
/// riconservazione parte da sé, dopo [`RECHECK`].
pub fn supervise(app: &AppHandle) {
    let (Some(monitor), Some(check)) = (
        app.try_state::<Arc<crate::daemon::Monitor>>(),
        app.try_state::<Shared>(),
    ) else {
        return;
    };
    let monitor = Arc::clone(monitor.inner());
    let check = Arc::clone(check.inner());
    tauri::async_runtime::spawn_blocking(move || run(monitor, check));
}

fn run(monitor: Arc<crate::daemon::Monitor>, check: Shared) {
    let view = monitor.current();
    let ceremony = matches!(pairing::status(), Ok(report) if pairing::window_alive(&report));
    let decision = locked(&check).decision(&view, ceremony);
    match decision {
        Decision::Leave => {}
        Decision::Wait => {
            // Una cerimonia in corso non si interrompe: si riconserva dopo,
            // una volta sola alla volta.
            if locked(&check).claim_recheck() {
                let again = Arc::clone(&monitor);
                let shared = Arc::clone(&check);
                std::thread::spawn(move || {
                    std::thread::sleep(RECHECK);
                    locked(&shared).rechecked();
                    run(again, shared);
                });
            }
        }
        Decision::Restart => {
            if let DaemonView::Running { build_id, .. } = &view {
                locked(&check).replaced(build_id.as_deref().unwrap_or(LEGACY));
            }
            eprintln!(
                "totum-desktop: il daemon in esecuzione è di un'altra build: riparte dal pacchetto"
            );
            let binary = crate::daemon::daemon_binary;
            if let Err(error) = crate::daemon::restart(&monitor, &binary) {
                eprintln!("totum-desktop: il daemon non è ripartito dal pacchetto: {error}");
            }
        }
    }
}

fn locked(check: &Shared) -> std::sync::MutexGuard<'_, Check> {
    check.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::{Check, Decision, LEGACY, decide};

    const BUNDLE: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const OTHER: &str = "1111111111111111111111111111111111111111111111111111111111111111";

    fn running(build_id: Option<&str>) -> crate::daemon::DaemonView {
        crate::daemon::DaemonView::Running {
            hub_version: "0.1.0".to_owned(),
            identity: crate::daemon::IdentityView::NotInitialized,
            hub: None,
            channel: None,
            build_id: build_id.map(str::to_owned),
        }
    }

    /// AD-072: stesso identificativo non fa nulla, uno diverso senza cerimonia
    /// riavvia, con la cerimonia aspetta, lo stesso già sostituito non si
    /// ritenta, un daemon senza identificativo (di prima di AD-072) è
    /// un'altra build, e senza l'identificativo del pacchetto non si sa nulla.
    #[test]
    fn the_decision_follows_the_build_ids_and_the_ceremony() {
        assert_eq!(
            decide(Some(BUNDLE), Some(BUNDLE), false, false),
            Decision::Leave
        );
        assert_eq!(
            decide(Some(OTHER), Some(BUNDLE), false, false),
            Decision::Restart
        );
        assert_eq!(
            decide(Some(OTHER), Some(BUNDLE), false, true),
            Decision::Wait
        );
        assert_eq!(
            decide(Some(OTHER), Some(BUNDLE), true, false),
            Decision::Leave,
            "già sostituito: non si riprova"
        );
        assert_eq!(
            decide(Some(OTHER), Some(BUNDLE), true, true),
            Decision::Leave
        );
        assert_eq!(
            decide(None, Some(BUNDLE), false, false),
            Decision::Restart,
            "un daemon di prima di AD-072 si sostituisce"
        );
        assert_eq!(decide(None, Some(BUNDLE), false, true), Decision::Wait);
        assert_eq!(decide(None, Some(BUNDLE), true, false), Decision::Leave);
        assert_eq!(decide(Some(OTHER), None, false, false), Decision::Leave);
        assert_eq!(decide(None, None, false, false), Decision::Leave);
    }

    #[test]
    fn the_check_remembers_what_it_replaced_and_one_recheck_at_a_time() {
        let mut check = Check::new(Some(BUNDLE.to_owned()));
        assert_eq!(check.bundle(), Some(BUNDLE));
        assert_eq!(
            check.decision(&running(Some(BUNDLE)), false),
            Decision::Leave
        );
        assert_eq!(
            check.decision(&running(Some(OTHER)), false),
            Decision::Restart
        );
        assert_eq!(
            check.decision(&running(Some(OTHER)), true),
            Decision::Wait,
            "con una cerimonia si aspetta"
        );
        assert_eq!(
            check.decision(&crate::daemon::DaemonView::Stopped, false),
            Decision::Leave
        );
        assert_eq!(check.decision(&running(None), false), Decision::Restart);
        check.replaced(LEGACY);
        assert_eq!(
            check.decision(&running(None), false),
            Decision::Leave,
            "un daemon senza identificativo si sostituisce una volta sola"
        );

        check.replaced(OTHER);
        assert_eq!(
            check.decision(&running(Some(OTHER)), false),
            Decision::Leave
        );
        // Un terzo identificativo, mai visto, è da sostituire.
        const THIRD: &str = "2222222222222222222222222222222222222222222222222222222222222222";
        assert_eq!(
            check.decision(&running(Some(THIRD)), false),
            Decision::Restart
        );

        // Una riconservazione alla volta.
        assert!(check.claim_recheck());
        assert!(!check.claim_recheck());
        check.rechecked();
        assert!(check.claim_recheck());
    }

    /// L'identificativo del pacchetto è l'impronta del binario, com'è quella
    /// che il daemon fa di se stesso.
    #[test]
    fn the_bundle_id_is_the_digest_of_the_packaged_daemon() {
        let path = std::env::temp_dir().join(format!("totum-desktop-build-{}", std::process::id()));
        let mut file = std::fs::File::create(&path).expect("file di prova");
        file.write_all(b"totum-daemon di prova").expect("scritto");
        let id = totum_daemon::admin::build_id_of(&path).expect("impronta");
        assert_eq!(id.len(), 64);
        assert!(
            id.bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        );
        // La stessa funzione, lo stesso risultato.
        assert_eq!(
            totum_daemon::admin::build_id_of(&path).ok().as_deref(),
            Some(id.as_str())
        );
        std::fs::remove_file(&path).ok();
        assert!(totum_daemon::admin::build_id_of(&path).is_err());
    }
}
