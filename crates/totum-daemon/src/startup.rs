//! Inizializzazione operativa del daemon (D3, passo P8; journal in D4;
//! endpoint amministrativo in D5.1; hub residente in M2.3; endpoint del
//! controller in M3.2 e nella named pipe di Windows in M3.3).
//!
//! Collega i moduli nell'ordine del piano: la radice verificata e il lock
//! esclusivo arrivano dal chiamante; il modulo completa i soli file iniziali
//! mancanti di identità e registro, riclassifica la coerenza, apre
//! [`config::Store`] e infine il journal, prima della prontezza. Configurazione
//! e journal condividono lo stesso accesso alla radice bloccata: nessuno dei
//! due può sopravvivere al rilascio del lock e il lock resta acquisito finché
//! l'ultimo utilizzatore vive.
//!
//! L'inizializzazione di identità e registro resta esclusiva: avviene sul
//! [`LockedRoot`] unico, prima che l'accesso venga condiviso, con lo stesso
//! riferimento esclusivo degli incrementi precedenti.
//!
//! Dopo il journal vengono creati e protetti gli endpoint locali: quello
//! amministrativo, sempre, e — dal M3.2 — quello del controller di prova,
//! soltanto se la voce `local-test` del registro è attiva con nome e grant
//! fissi. Su macOS e Linux sono socket di dominio Unix nella stessa radice;
//! su Windows (M3.3) sono named pipe derivate dal SID dell'account, delle quali
//! qui è creata la prima istanza. Il registro si legge una volta qui, prima
//! della prontezza, e la voce alterata conta come non abilitata. La prontezza
//! dichiarata dal binario segue queste aperture: prima degli endpoint non
//! esiste alcun canale locale.
//!
//! Dal M2.3 lo [`Startup`] cede il journal all'hub residente
//! ([`crate::resident`]), che da quel momento ne è il solo proprietario, e gli
//! offre la cella del riepilogo che l'endpoint amministrativo legge e, dal
//! M3.2, l'endpoint del controller già creato.
//!
//! Dal D15 (AD-051) lo [`Startup`] ha una fine esplicita: con l'arresto
//! ordinato l'endpoint amministrativo viene fermato e rilasciato
//! ([`Startup::close_admin`]) e lo stato — store, radice e lock — è distrutto
//! in modo esplicito dal binario, che possiede lo [`Startup`].
//!
//! Dal D16 (AD-058) lo [`Startup`] possiede anche il log del processo: il log
//! si apre subito dopo il lock e prima del journal, resta vivo per tutta la
//! vita del processo e si chiude con [`Startup::finish_log`], che scrive
//! l'ultimo record prima che lo stato — e con lui il lock — sia rilasciato.
//! Un'apertura che fallisce non è un errore di avvio: il processo gira senza
//! log e la diagnosi è riportata dal binario prima della prontezza.
//!
//! Non esistono qui classificatori, regole di persistenza o controlli di
//! sicurezza propri: ogni decisione, scrittura, recupero, migrazione e rifiuto
//! appartiene a `identity`, `config`, `journal`, `admin`, `controller` e
//! `controller_registry`. Il modulo non apre socket di rete e non guarda lo
//! standard input.

use std::error::Error;
use std::fmt;
use std::path::PathBuf;
use std::time::{Instant, SystemTime};

use crate::config::{ConfigError, Store};
use crate::diagnostics::events::{Event, EventLog, LogService};
use crate::identity::{IdentityError, InitError};
use crate::journal::{Journal, JournalError};
use crate::platform::{LockedRoot, SharedRoot};
use crate::{config, identity, journal};

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use crate::admin::{AdminError, Listener};
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use crate::administration;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use crate::controller::Listener as ControllerListener;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use crate::controller_registry::LocalTest;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use crate::resident::SummaryCell;

/// Esito dell'inizializzazione operativa.
#[derive(Debug)]
pub struct Startup {
    store: Store,
    /// Journal aperto prima della prontezza. Da [`Startup::take_journal`] in
    /// poi appartiene all'hub residente e qui resta `None`.
    journal: Option<Journal>,
    identity: identity::Startup,
    config: config::Startup,
    journal_startup: journal::Startup,
    root: PathBuf,
    /// Accesso condiviso alla radice bloccata: trattiene il lock e consente
    /// di leggere i documenti di stato con le primitive verificate.
    shared: SharedRoot,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    admin: Listener,
    /// Endpoint del controller di prova, creato soltanto se `local-test` era
    /// attivo con nome e grant fissi (M3.2; su Windows la prima istanza della
    /// pipe, M3.3). Da [`Startup::take_controller"] in poi appartiene all'hub
    /// residente e qui resta `None`.
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    controller: Option<ControllerListener>,
    /// Stato della voce `local-test` letto all'avvio (M3.2).
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    local_test: LocalTest,
    /// Log del processo residente (D16): il servizio che possiede
    /// `Diagnostics` per tutta la vita del processo. `None` quando l'apertura
    /// è fallita, e in quel caso `log_failure` ne conserva la diagnosi.
    log: Option<LogService>,
    /// Diagnosi di un'apertura del log fallita (D16): il processo gira senza
    /// log e il binario la riporta prima della prontezza.
    log_failure: Option<String>,
}

impl Startup {
    /// Store della configurazione, che condivide radice e lock con il journal.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Journal aperto prima della prontezza, che trattiene radice e lock.
    /// È `None` dopo [`Startup::take_journal`], quando l'hub residente ne è
    /// il solo proprietario.
    pub fn journal(&self) -> Option<&Journal> {
        self.journal.as_ref()
    }

    /// Cede il journal all'hub residente (M2.3): lo restituisce e da qui in
    /// poi lo [`Startup`] non lo trattiene più. `None` se è già stato ceduto.
    pub fn take_journal(&mut self) -> Option<Journal> {
        self.journal.take()
    }

    /// Cede l'endpoint del controller all'hub residente (M3.2, M3.3): lo
    /// restituisce e da qui in poi lo [`Startup`] non lo trattiene più. `None`
    /// se `local-test` non era abilitato o se è già stato ceduto.
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn take_controller(&mut self) -> Option<ControllerListener> {
        self.controller.take()
    }

    /// Stato della voce `local-test` letto all'avvio (M3.2): l'endpoint del
    /// controller esiste soltanto per [`LocalTest::Enabled`].
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub fn local_test(&self) -> LocalTest {
        self.local_test
    }

    /// Radice verificata su cui sono aperti i documenti di stato.
    pub(crate) fn verified_root(&self) -> &crate::platform::VerifiedRoot {
        self.shared.verified_root()
    }

    /// Radice verificata e lock, condivisi con i thread che servono i canali
    /// (D13 P5). È la stessa radice che lo [`Startup`] trattiene: l'`Arc` è
    /// copiato e il lock resta acquisito per tutta la vita del processo.
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn shared(&self) -> crate::platform::SharedRoot {
        self.shared.clone()
    }

    /// Cella del riepilogo dell'hub, la stessa che l'endpoint amministrativo
    /// riporta in `getStatus` (M2.3).
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub fn hub_summary(&self) -> SummaryCell {
        self.admin.summary()
    }

    /// Esito della prima inizializzazione di identità e registro.
    pub fn identity(&self) -> &identity::Startup {
        &self.identity
    }

    /// Esito dell'apertura della configurazione.
    pub fn config(&self) -> &config::Startup {
        &self.config
    }

    /// Esito dell'apertura del journal.
    pub fn journal_startup(&self) -> &journal::Startup {
        &self.journal_startup
    }

    /// Il canale verso il log del processo (D16), da dare ai componenti che
    /// producono eventi; `None` quando l'apertura è fallita.
    pub fn log(&self) -> Option<EventLog> {
        self.log.as_ref().map(LogService::log)
    }

    /// La diagnosi di un'apertura del log fallita (D16); `None` quando il log
    /// è aperto.
    pub fn log_failure(&self) -> Option<&str> {
        self.log_failure.as_deref()
    }

    /// Chiude il log del processo (D16): scrive `last` come ultimo record e
    /// attende che sia scritto, al più fino a `deadline`. Nulla è lasciato per
    /// il rilascio dello stato, così nessun record segue l'ultimo e nessuna
    /// scrittura avviene senza il lock. Un log non aperto, già chiuso o che
    /// non ha fatto in tempo non è un errore: l'esito dell'arresto non
    /// dipende mai dal log.
    pub fn finish_log(&mut self, last: Event, deadline: Instant) {
        if let Some(service) = self.log.take() {
            service.finish(last, deadline);
        }
    }

    /// Percorso della radice di stato ancorata.
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    /// Endpoint amministrativo in ascolto, pronto prima della prontezza.
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub fn admin(&self) -> &Listener {
        &self.admin
    }

    /// Arresto ordinato (D15): l'endpoint amministrativo smette di accettare e
    /// viene rilasciato.
    ///
    /// Attende che le connessioni amministrative in corso concludano — al più
    /// entro il limite dello scambio e la scadenza complessiva `deadline` —
    /// poi chiude il socket e rimuove le sue voci con il ricontrollo
    /// dell'identità; su Windows la pipe sparisce con l'ultimo handle.
    /// Restituisce quante connessioni non hanno fatto in tempo a concludere.
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub fn close_admin(&mut self, deadline: std::time::Instant) -> Result<usize, AdminError> {
        self.admin.stop(deadline)
    }
}

/// Guasto dell'inizializzazione operativa.
///
/// Ogni variante incapsula l'errore del modulo che ha rifiutato l'operazione;
/// nessuna produce uno stato alternativo o una riparazione. Un errore di
/// inizializzazione di identità riporta i file già pubblicati prima del guasto.
#[derive(Debug)]
pub enum StartupError {
    /// Identità e registro non sono stati completati.
    IdentityInitialization(InitError),
    /// Dopo l'inizializzazione la classificazione non conferma due componenti
    /// presenti e iniziali.
    IdentityVerification(IdentityError),
    /// La configurazione non è stata aperta: rifiuto, recupero o migrazione
    /// falliti prima del punto di commit.
    Configuration(ConfigError),
    /// Il journal non è stato aperto: rifiuto o errore bloccante prima della
    /// prontezza.
    Journal(JournalError),
    /// L'endpoint amministrativo non è stato creato o protetto.
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    Admin(AdminError),
    /// Il registro dei controller non è leggibile dall'amministrazione locale
    /// (M3.2).
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    Registry(administration::AdminError),
    /// Il registro dei controller non è stato portato alla versione corrente
    /// (D13 P2).
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    RegistryUpgrade(administration::AdminError),
    /// L'endpoint del controller non è stato creato o protetto (M3.2; su
    /// Windows, M3.3, la prima istanza della pipe).
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    Controller(AdminError),
}

impl fmt::Display for StartupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StartupError::IdentityInitialization(error) => write!(f, "{error}"),
            StartupError::IdentityVerification(error) => write!(
                f,
                "verifica dell'identità dopo l'inizializzazione fallita: {error}"
            ),
            StartupError::Configuration(error) => {
                write!(f, "apertura della configurazione fallita: {error}")
            }
            StartupError::Journal(error) => {
                write!(f, "apertura del journal fallita: {error}")
            }
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            StartupError::Admin(error) => {
                write!(f, "apertura dell'endpoint amministrativo fallita: {error}")
            }
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            StartupError::Registry(error) => {
                write!(f, "lettura di controllers.json fallita: {error}")
            }
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            StartupError::RegistryUpgrade(error) => {
                write!(f, "migrazione di controllers.json fallita: {error}")
            }
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            StartupError::Controller(error) => {
                write!(f, "apertura dell'endpoint del controller fallita: {error}")
            }
        }
    }
}

impl Error for StartupError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            StartupError::IdentityInitialization(error) => Some(error),
            StartupError::IdentityVerification(error) => Some(error),
            StartupError::Configuration(error) => Some(error),
            StartupError::Journal(error) => Some(error),
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            StartupError::Admin(error) => Some(error),
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            StartupError::Registry(error) => Some(error),
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            StartupError::RegistryUpgrade(error) => Some(error),
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            StartupError::Controller(error) => Some(error),
        }
    }
}

/// Completa l'inizializzazione, apre configurazione e journal sotto lo stesso
/// lock.
///
/// Il chiamante deve aver già risolto, verificato e ancorato la radice e
/// acquisito il lock esclusivo con [`platform::lock`](crate::platform::lock):
/// prima di questa chiamata nessun percorso operativo legge o scrive lo stato.
/// La sequenza è:
///
/// 1. [`identity::initialize`] classifica identità, registro, configurazione e
///    backup e pubblica soltanto i file iniziali mancanti; richiede il
///    riferimento esclusivo, quindi due inizializzazioni concorrenti sulla
///    stessa radice non compilano;
/// 2. la coerenza viene riclassificata e deve risultare iniziale per entrambi i
///    componenti; un contenuto comparso nel frattempo senza rispettare il lock
///    è un rifiuto, mai una riscrittura;
/// 3. l'accesso unico viene condiviso e un `controllers.json` della versione
///    precedente viene riscritto nella corrente, soltanto in avanti e ancora
///    sotto il lock (D13 P2); [`Store::open_shared`] applica poi la propria
///    decisione con la coerenza aggiornata, persistendo prima esecuzione,
///    recupero o migrazione;
/// 4. il log del processo si apre (D16): [`LogService::start`] occupa lo
///    slot della diagnostica, applica la retention, scrive l'eventuale
///    `daemon.unclean_stop` dell'esecuzione precedente e avvia il thread che
///    possiede l'oggetto. Un'apertura che fallisce non ferma l'avvio: il
///    processo gira senza log e la diagnosi è riportata dal binario;
/// 5. [`Journal::open`] classifica o inizializza il journal sullo stesso
///    accesso, prima che il daemon dichiari la prontezza. Un errore bloccante
///    produce una diagnosi e nessuna prontezza;
/// 6. [`Listener::bind`] crea e protegge l'endpoint amministrativo —
///    `admin.sock` nella stessa radice su macOS e Linux, la prima istanza della
///    named pipe su Windows —, recuperando soltanto un residuo verificato.
///    Anche questo errore precede la prontezza;
/// 7. il registro dei controller viene letto una volta (M3.2): se `local-test`
///    è attivo con nome e grant fissi, l'endpoint del controller viene creato
///    e protetto con le stesse primitive — `controller.sock` su macOS e Linux,
///    la prima istanza di `\\.\pipe\totum-controller-<SID>` su Windows
///    (M3.3) —; altrimenti non nasce e la voce alterata è soltanto segnalata.
///    Un registro illeggibile o un endpoint non creato precedono la prontezza.
///
/// Dopo questo passo il binario cede il journal all'hub residente
/// ([`crate::resident`]), che lo possiede da solo, e solo allora dichiara la
/// prontezza.
///
/// Un errore prima del punto di commit di una singola operazione garantisce che
/// quella generazione è intatta; gli esiti di commit già avvenuti sono riportati
/// da [`identity::Startup`], [`config::Startup`] e [`journal::Startup`], non da
/// un errore.
pub fn open(mut locked: LockedRoot) -> Result<Startup, StartupError> {
    let root = locked.path().to_path_buf();

    let identity_startup =
        identity::initialize(&mut locked).map_err(StartupError::IdentityInitialization)?;

    let classification =
        identity::classify(locked.verified_root()).map_err(StartupError::IdentityVerification)?;
    let coherence = classification.coherence();
    classification
        .require_initial()
        .map_err(StartupError::IdentityVerification)?;

    let shared = locked.share();

    // D13 P2: un registro della versione precedente viene riscritto nella
    // corrente sotto lo stesso lock, prima della configurazione e del journal.
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    administration::upgrade_registry(&shared, now_unix_ms())
        .map_err(StartupError::RegistryUpgrade)?;

    let (store, config_startup) =
        Store::open_shared(shared.clone(), coherence).map_err(StartupError::Configuration)?;
    // D16: il log precede il journal e resta aperto per tutta la vita del
    // processo; un'apertura che fallisce lascia il daemon senza log.
    let (log, log_failure) = match LogService::start(shared.clone(), SystemTime::now()) {
        Ok(service) => (Some(service), None),
        Err(error) => (None, Some(error.to_string())),
    };
    let (journal, journal_startup) =
        Journal::open(shared.clone()).map_err(StartupError::Journal)?;
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    let admin = Listener::bind(&shared, &identity_startup.identity).map_err(StartupError::Admin)?;
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    let (controller, local_test) = controller_endpoint(&shared)?;

    Ok(Startup {
        store,
        journal: Some(journal),
        identity: identity_startup,
        config: config_startup,
        journal_startup,
        root,
        shared,
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        admin,
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        controller,
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        local_test,
        log,
        log_failure,
    })
}

/// L'istante corrente in millisecondi dall'epoca, per la scadenza che la
/// migrazione del registro dà alle voci mai contattate (AD-070).
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |passed| {
            u64::try_from(passed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Legge il registro e decide l'endpoint del controller (M3.2, M3.3): esiste
/// soltanto per una voce `local-test` attiva con nome e grant fissi.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn controller_endpoint(
    shared: &SharedRoot,
) -> Result<(Option<ControllerListener>, LocalTest), StartupError> {
    let registry =
        administration::load_registry(shared.verified_root()).map_err(StartupError::Registry)?;
    let local_test = registry.local_test();
    if local_test != LocalTest::Enabled {
        return Ok((None, local_test));
    }
    let listener = ControllerListener::bind(shared).map_err(StartupError::Controller)?;
    Ok((Some(listener), local_test))
}
