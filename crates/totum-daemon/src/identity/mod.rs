//! Identità dell'hub, archivio delle chiavi e registro dei controller
//! (D3, passo P7; D11).
//!
//! Il modulo implementa lo stato persistito dell'identità e il contenitore del
//! registro. Dal D11 `identity.json` contiene
//! `{"schemaVersion":2,"state":"initialized"}` e l'archivio `keys.json` contiene
//! la chiave software dell'hub, uno scalare P-256 di 32 byte; la versione 1
//! scritta da D3 (`{"schemaVersion":1,"state":"notInitialized"}`) resta
//! leggibile e viene migrata soltanto in avanti alla prima apertura del D11.
//! `controllers.json` contiene il registro: schema 1 vuoto oppure lo schema 2
//! presentato dall'amministrazione locale (D10).
//!
//! Regole:
//!
//! - i file si leggono soltanto attraverso le primitive verificate di
//!   [`platform`](crate::platform), con un limite di [`MAX_IDENTITY_BYTES`] per
//!   file; un collegamento, un tipo, un proprietario o una protezione errati
//!   sono rifiuti e non vengono riparati;
//! - l'assenza è riconosciuta soltanto dall'esito dedicato
//!   [`PlatformError::FileAbsent`]; nessun altro errore diventa assenza;
//! - un documento deve essere un oggetto JSON con tipi esatti: campi
//!   sconosciuti, duplicati, mancanti o troncati e schemi non compresi sono
//!   rifiutati;
//! - un'identità schema 2 senza archivio è un rifiuto: la chiave non viene mai
//!   rigenerata per omissione, perché cambierebbe l'identità dell'hub;
//! - l'archivio non viene mai creato durante una lettura: la classificazione è
//!   in sola lettura e produce stati tipizzati per
//!   [`config::CoherenceInput`](crate::config::CoherenceInput), mantenendo
//!   distinta l'assenza da un file presente;
//! - la prima inizializzazione richiede un accesso esclusivo al [`LockedRoot`]
//!   (`&mut`), scrive soltanto i file mancanti con temporanei protetti e
//!   pubblicazione senza sovrascrittura, nell'ordine archivio → identità →
//!   registro; non crea la configurazione;
//! - l'accesso esclusivo è garantito dall'API: due chiamate concorrenti sulla
//!   stessa radice non compilano, mentre radici diverse restano indipendenti;
//! - i file non sono una tupla atomica: la pubblicazione di ciascuno è il
//!   proprio punto di commit e un arresto fra due lascia uno stato parziale che
//!   il riavvio completa;
//! - [`reset_identity`] è l'unico percorso che cancella l'associazione dei
//!   controller e sostituisce la chiave: richiede conferma esplicita, svuota il
//!   registro, apre una nuova epoca del journal e cancella i log prima di
//!   sostituire l'archivio.

use std::ffi::OsStr;
use std::io::Read;

use crate::config::{self, CoherenceInput, Component, ComponentState, Decision};
use crate::platform::{LockedRoot, PlatformError, VerifiedRoot};

mod archive;
mod document;
mod error;
mod reset;
mod write;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod write_tests;

pub use archive::{FINGERPRINT_BYTES, fingerprint_hex};
pub use error::{IdentityError, InitError};
pub use reset::{Reset, ResetError, reset_identity};
pub use write::{Commit, Created};

/// Nome del file di stato dell'identità.
pub const IDENTITY_FILE: &str = "identity.json";
/// Nome del contenitore del registro dei controller.
pub const CONTROLLERS_FILE: &str = "controllers.json";
/// Lunghezza della chiave pubblica compressa dell'hub.
pub use archive::HUB_PUBLIC_KEY_BYTES;
/// Nome del file dell'archivio delle chiavi.
pub use archive::KEY_ARCHIVE_FILE;

/// Chiave pubblica compressa dell'hub, in sola lettura.
///
/// La chiave pubblica serve alla cerimonia di pairing (D12 P3) per il codice
/// di verifica. Deriva dallo scalare dell'archivio e non è un segreto; il file
/// assente o inutilizzabile è un errore e non viene ricreato.
pub fn hub_public_key(
    root: &VerifiedRoot,
) -> Result<[u8; archive::HUB_PUBLIC_KEY_BYTES], IdentityError> {
    let scalar = archive::scalar(root)?;
    archive::public_key(&scalar)
}

/// Scalare dell'hub per la costruzione del certificato del canale (D13).
///
/// Il materiale è restituito solo all'interno del crate, in un contenitore
/// azzerato all'uscita, e non può essere raggiunto dalla CLI né dai contratti.
/// Il file assente o inutilizzabile è un errore e non viene rigenerato.
pub(crate) fn hub_key_scalar(
    root: &VerifiedRoot,
) -> Result<zeroize::Zeroizing<[u8; archive::HUB_KEY_BYTES]>, IdentityError> {
    archive::scalar(root).map(zeroize::Zeroizing::new)
}

/// Versione dello schema di identità scritta da questo incremento.
pub const IDENTITY_SCHEMA_VERSION: u64 = 2;
/// Versione dello schema di identità scritta da D3, ancora leggibile.
pub const IDENTITY_V1_SCHEMA_VERSION: u64 = 1;
/// Versione dello schema del registro compresa da questo incremento.
pub const CONTROLLERS_SCHEMA_VERSION: u64 = 1;
/// Stato persistito da D3: nessuna chiave era stata generata.
pub const INITIAL_STATE: &str = "notInitialized";
/// Stato persistito dal D11: l'archivio delle chiavi è stato creato.
pub const INITIALIZED_STATE: &str = "initialized";
/// Revisione iniziale dei grant.
pub const INITIAL_GRANT_REVISION: u64 = 0;
/// Limite di lettura di un file di identità: 64 KiB.
pub const MAX_IDENTITY_BYTES: u64 = 64 * 1024;

/// Classificazioni massime per un'apertura: un oggetto comparso durante la
/// creazione richiede una nuova classificazione, senza cicli illimitati.
const MAX_INIT_ATTEMPTS: u32 = 3;

/// Stato persistito dell'identità.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    /// D3: nessuna identità crittografica è stata creata.
    NotInitialized,
    /// D11: l'archivio delle chiavi è presente e l'impronta è quella locale.
    Initialized {
        fingerprint: [u8; FINGERPRINT_BYTES],
    },
}

impl State {
    /// Nome persistito dello stato.
    pub fn as_str(self) -> &'static str {
        match self {
            State::NotInitialized => INITIAL_STATE,
            State::Initialized { .. } => INITIALIZED_STATE,
        }
    }

    /// Impronta locale, presente soltanto quando lo stato è inizializzato.
    pub fn fingerprint(self) -> Option<[u8; FINGERPRINT_BYTES]> {
        match self {
            State::NotInitialized => None,
            State::Initialized { fingerprint } => Some(fingerprint),
        }
    }
}

/// Stato dell'identità caricato in memoria.
///
/// La revisione dei grant e il numero di controller descrivono il registro
/// iniziale e non esiste un percorso che li modifichi qui.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Identity {
    state: State,
    grant_revision: u64,
    controller_count: usize,
}

impl Identity {
    /// Valori iniziali tenuti in memoria (D3).
    pub fn initial() -> Self {
        Self {
            state: State::NotInitialized,
            grant_revision: INITIAL_GRANT_REVISION,
            controller_count: 0,
        }
    }

    /// Identità inizializzata con l'impronta della chiave locale.
    pub fn initialized(fingerprint: [u8; FINGERPRINT_BYTES]) -> Self {
        Self {
            state: State::Initialized { fingerprint },
            grant_revision: INITIAL_GRANT_REVISION,
            controller_count: 0,
        }
    }

    /// Stato persistito dell'identità.
    pub fn state(&self) -> State {
        self.state
    }

    /// Impronta locale, presente soltanto quando l'identità è inizializzata.
    pub fn fingerprint(&self) -> Option<[u8; FINGERPRINT_BYTES]> {
        self.state.fingerprint()
    }

    /// Revisione dei grant.
    pub fn grant_revision(&self) -> u64 {
        self.grant_revision
    }

    /// Numero di controller registrati.
    pub fn controller_count(&self) -> usize {
        self.controller_count
    }

    /// Indica se lo stato è quello iniziale di D3.
    pub fn is_initial(&self) -> bool {
        self.state == State::NotInitialized
            && self.grant_revision == INITIAL_GRANT_REVISION
            && self.controller_count == 0
    }

    /// Indica se l'identità è inizializzata con una chiave locale.
    pub fn is_initialized(&self) -> bool {
        matches!(self.state, State::Initialized { .. })
    }
}

/// Esito osservato di un singolo file di identità o registro.
#[derive(Debug)]
pub enum Observation {
    /// Il file non esiste nella radice verificata.
    Absent,
    /// `identity.json` schema 1 con lo stato iniziale di D3.
    Initial,
    /// `identity.json` schema 2 con lo stato inizializzato.
    Initialized,
    /// Il registro schema 2 è valido e presentato: contiene controller
    /// amministrati da D10. È uno stato normale, non una prima esecuzione.
    Registered,
    /// Il documento è valido ma non iniziale; non è ammesso.
    NonInitial { detail: String },
    /// Il file è inutilizzabile: corrotto, schema non compreso, tipo,
    /// proprietario o protezioni errate, oltre il limite di lettura.
    Unusable(IdentityError),
}

impl Observation {
    /// Stato equivalente per [`config::CoherenceInput`].
    pub fn component_state(&self) -> ComponentState {
        match self {
            Observation::Absent => ComponentState::Absent,
            // Un registro presentato è utilizzabile come quello iniziale e
            // un'identità schema 2 come quella schema 1: la configurazione non
            // distingue gli stati.
            Observation::Initial | Observation::Initialized | Observation::Registered => {
                ComponentState::Initial
            }
            Observation::NonInitial { .. } => ComponentState::NonInitial,
            Observation::Unusable(_) => ComponentState::Unusable,
        }
    }

    /// Indica se il file è assente.
    pub fn is_absent(&self) -> bool {
        matches!(self, Observation::Absent)
    }

    /// Indica se il file è presente e utilizzabile.
    pub fn is_initial(&self) -> bool {
        matches!(
            self,
            Observation::Initial | Observation::Initialized | Observation::Registered
        )
    }

    /// Indica se il registro presenta controller amministrati.
    pub fn is_registered(&self) -> bool {
        matches!(self, Observation::Registered)
    }
}

/// Esito osservato dell'archivio delle chiavi.
#[derive(Debug)]
pub enum ArchiveObservation {
    /// `keys.json` non esiste nella radice verificata.
    Absent,
    /// L'archivio è valido e l'impronta è quella della chiave locale.
    Valid {
        fingerprint: [u8; FINGERPRINT_BYTES],
    },
    /// L'archivio esiste ma è inutilizzabile: malformato, schema non compreso,
    /// scalare fuori intervallo o protezioni errate.
    Unusable(IdentityError),
}

impl ArchiveObservation {
    /// Indica se l'archivio è valido.
    pub fn is_valid(&self) -> bool {
        matches!(self, ArchiveObservation::Valid { .. })
    }

    /// Impronta della chiave locale, presente soltanto per un archivio valido.
    pub fn fingerprint(&self) -> Option<[u8; FINGERPRINT_BYTES]> {
        match self {
            ArchiveObservation::Valid { fingerprint } => Some(*fingerprint),
            ArchiveObservation::Absent | ArchiveObservation::Unusable(_) => None,
        }
    }
}

/// Classificazione in sola lettura dei file di identità, registro e archivio.
#[derive(Debug)]
pub struct Classification {
    pub identity: Observation,
    pub controllers: Observation,
    pub archive: ArchiveObservation,
}

impl Classification {
    /// Input di coerenza per il modulo `config`.
    ///
    /// L'assenza resta [`ComponentState::Absent`], distinta da un file
    /// iniziale presente: la configurazione rifiuta una propria presenza senza
    /// entrambi i componenti.
    pub fn coherence(&self) -> CoherenceInput {
        CoherenceInput {
            identity: self.identity.component_state(),
            registry: self.controllers.component_state(),
        }
    }

    /// Stato dell'identità per la configurazione.
    pub fn identity_state(&self) -> ComponentState {
        self.identity.component_state()
    }

    /// Stato del registro per la configurazione.
    pub fn registry_state(&self) -> ComponentState {
        self.controllers.component_state()
    }

    /// Richiede che entrambi i componenti siano presenti e iniziali.
    ///
    /// Consuma la classificazione: un file assente, non iniziale o
    /// inutilizzabile produce [`IdentityError`] con il componente interessato.
    /// Usata dopo [`initialize`] per confermare che lo stato osservato è
    /// quello atteso prima di aprire la configurazione.
    pub fn require_initial(self) -> Result<(), IdentityError> {
        require_presence(self.identity, Component::Identity)?;
        require_presence(self.controllers, Component::Registry)
    }
}

fn require_presence(observation: Observation, component: Component) -> Result<(), IdentityError> {
    match observation {
        Observation::Initial | Observation::Initialized | Observation::Registered => Ok(()),
        Observation::Absent => Err(IdentityError::IncoherentState { component }),
        Observation::NonInitial { detail } => Err(IdentityError::NonInitial { component, detail }),
        Observation::Unusable(error) => Err(error),
    }
}

/// Esito dell'inizializzazione.
#[derive(Debug)]
pub struct Startup {
    /// Stato caricato dopo le scritture.
    pub identity: Identity,
    /// File pubblicati da questa chiamata, nell'ordine di creazione.
    pub created: Vec<Created>,
    /// Temporanei del namespace `.identity.` rimossi prima delle scritture.
    pub discarded_temporaries: Vec<std::ffi::OsString>,
}

/// Classifica identità, registro e archivio senza modificare nulla.
///
/// La radice deve essere già verificata e ancorata da
/// [`platform::prepare_root`](crate::platform::prepare_root). Il percorso viene
/// ricontrollato prima della lettura: una rinomina o una sostituzione produce
/// [`IdentityError::Protection`] e un rifiuto. Un file assente nella radice
/// verificata produce `FileAbsent` e diventa [`Observation::Absent`] o
/// [`ArchiveObservation::Absent`]; nessun altro errore viene interpretato come
/// assenza.
pub fn classify(root: &VerifiedRoot) -> Result<Classification, IdentityError> {
    root.verify_path().map_err(IdentityError::Protection)?;
    Ok(Classification {
        identity: observe_identity(root),
        controllers: observe_controllers(root),
        archive: archive::observe(root),
    })
}

/// Inizializza i soli file mancanti sotto il lock esclusivo della radice.
///
/// L'accesso esclusivo è imposto dalla firma: `&mut LockedRoot` impedisce due
/// chiamate concorrenti sulla stessa radice, quindi la pulizia dei temporanei
/// non può cancellare il temporaneo attivo di un'altra chiamata. Radici diverse
/// restano indipendenti e non esiste un lock globale. Dopo l'inizializzazione il
/// `LockedRoot` può essere trasferito a `config::Store`.
///
/// ```compile_fail,E0308
/// use std::thread;
/// use totum_daemon::identity;
/// use totum_daemon::platform::LockedRoot;
///
/// fn initialize_concurrently(locked: &LockedRoot) {
///     thread::scope(|scope| {
///         scope.spawn(|| identity::initialize(locked));
///         scope.spawn(|| identity::initialize(locked));
///     });
/// }
/// ```
///
/// Prima di qualunque scrittura classifica identità, registro, archivio,
/// configurazione e backup. Le regole sono:
///
/// - identità schema 2 e archivio valido: nessuna scrittura dell'identità;
/// - identità schema 2 senza archivio: rifiuto, la chiave non è rigenerata;
///   un archivio inutilizzabile è sempre un rifiuto;
/// - identità schema 1 con archivio valido, oppure con archivio assente e
///   configurazione presente (installazione aggiornata): l'archivio mancante
///   viene creato e `identity.json` è migrato a schema 2;
/// - entrambi i componenti assenti e configurazione e backup assenti: crea
///   archivio, identità e registro, in questo ordine;
/// - configurazione o backup presenti con un componente assente: rifiuto dello
///   stato incoerente, nessuna ricreazione parziale;
/// - un componente non iniziale o inutilizzabile, o una configurazione
///   inutilizzabile quando occorre scrivere: rifiuto senza modifiche.
///
/// La configurazione non viene mai creata da questo modulo. Ogni file viene
/// pubblicato senza sostituzione, tranne la migrazione dell'identità, che è una
/// sostituzione atomica; se una destinazione compare durante la creazione, la
/// classificazione viene ripetuta al massimo [`MAX_INIT_ATTEMPTS`] volte e
/// nulla viene sovrascritto.
pub fn initialize(locked: &mut LockedRoot) -> Result<Startup, InitError> {
    let root = locked.verified_root();
    let mut created = Vec::new();
    let mut discarded_temporaries = Vec::new();
    let mut appeared: Option<std::path::PathBuf> = None;

    for _ in 0..MAX_INIT_ATTEMPTS {
        let classification = match classify(root) {
            Ok(classification) => classification,
            Err(error) => return Err(InitError::new(error, created)),
        };
        let Classification {
            identity,
            controllers,
            archive: archive_observation,
        } = classification;

        let identity_action = match identity {
            Observation::Initialized => IdentityAction::Keep,
            Observation::Initial => IdentityAction::Migrate,
            Observation::Absent => IdentityAction::Create,
            Observation::Registered => {
                unreachable!("identity.json non produce lo stato del registro")
            }
            Observation::NonInitial { detail } => {
                return Err(InitError::new(
                    IdentityError::NonInitial {
                        component: Component::Identity,
                        detail,
                    },
                    created,
                ));
            }
            Observation::Unusable(error) => return Err(InitError::new(error, created)),
        };
        let identity_presence = match identity_action {
            IdentityAction::Create => Presence::Absent,
            IdentityAction::Keep | IdentityAction::Migrate => Presence::Initial,
        };
        let controllers_presence = match prepare(controllers, Component::Registry) {
            Ok(presence) => presence,
            Err(error) => return Err(InitError::new(error, created)),
        };

        let coherence = CoherenceInput {
            identity: identity_presence.component_state(),
            registry: controllers_presence.component_state(),
        };
        let decision = config::classify(root, coherence);
        if matches!(&decision, Decision::Refused(_)) {
            let Decision::Refused(error) = decision else {
                unreachable!("il ramo di rifiuto è già stato verificato")
            };
            return Err(match error {
                crate::config::ConfigError::IncoherentState { component } => {
                    InitError::new(IdentityError::IncoherentState { component }, created)
                }
                other => InitError::new(IdentityError::ConfigRefused(Box::new(other)), created),
            });
        }

        let archive_fingerprint = match archive_observation {
            ArchiveObservation::Valid { fingerprint } => Some(fingerprint),
            ArchiveObservation::Absent => None,
            ArchiveObservation::Unusable(error) => return Err(InitError::new(error, created)),
        };
        if matches!(identity_action, IdentityAction::Keep) && archive_fingerprint.is_none() {
            return Err(InitError::new(
                IdentityError::MissingKeyArchive {
                    path: root.path().join(KEY_ARCHIVE_FILE),
                },
                created,
            ));
        }
        let controllers_action = match controllers_presence {
            Presence::Absent => ControllersAction::Create,
            Presence::Initial => ControllersAction::Keep,
        };

        let writes = !matches!(identity_action, IdentityAction::Keep)
            || matches!(controllers_action, ControllersAction::Create)
            || archive_fingerprint.is_none();

        if !writes {
            match write::discard_temporaries(root) {
                Ok(discarded) => discarded_temporaries.extend(discarded),
                Err(error) => return Err(InitError::new(error, created)),
            }
            let fingerprint = archive_fingerprint.expect("l'archivio è valido senza scritture");
            return Ok(Startup {
                identity: Identity::initialized(fingerprint),
                created,
                discarded_temporaries,
            });
        }

        // Creare identità o registro è possibile soltanto in una prima
        // esecuzione: un'installazione con configurazione presente completa
        // soltanto l'archivio e la migrazione dell'identità schema 1.
        let creates_component = matches!(identity_action, IdentityAction::Create)
            || matches!(controllers_action, ControllersAction::Create);
        if creates_component && !matches!(decision, Decision::FirstRun { .. }) {
            let component = identity_presence
                .missing_component()
                .or_else(|| controllers_presence.missing_component())
                .unwrap_or(Component::Registry);
            return Err(InitError::new(
                IdentityError::IncoherentState { component },
                created,
            ));
        }

        match write::discard_temporaries(root) {
            Ok(discarded) => discarded_temporaries.extend(discarded),
            Err(error) => return Err(InitError::new(error, created)),
        }

        let mut fingerprint = archive_fingerprint;
        if fingerprint.is_none() {
            let scalar = match archive::generate() {
                Ok(scalar) => scalar,
                Err(error) => return Err(InitError::new(error, created)),
            };
            let value = archive::fingerprint(&scalar);
            let bytes = match archive::serialize(&scalar) {
                Ok(bytes) => bytes,
                Err(error) => return Err(InitError::new(error, created)),
            };
            match write::create_missing(root, KEY_ARCHIVE_FILE, &bytes) {
                Ok(file) => created.push(file),
                Err(IdentityError::AppearedDuringInitialization { path }) => {
                    appeared = Some(path);
                    continue;
                }
                Err(error) => return Err(InitError::new(error, created)),
            }
            fingerprint = Some(value);
        }

        match identity_action {
            IdentityAction::Keep => {}
            IdentityAction::Create | IdentityAction::Migrate => {
                let bytes = match document::serialize_identity() {
                    Ok(bytes) => bytes,
                    Err(error) => return Err(InitError::new(error, created)),
                };
                let outcome = match identity_action {
                    IdentityAction::Create => write::create_missing(root, IDENTITY_FILE, &bytes),
                    IdentityAction::Migrate => {
                        write::replace_atomically(root, IDENTITY_FILE, &bytes)
                    }
                    IdentityAction::Keep => unreachable!("il ramo è già stato distinto"),
                };
                match outcome {
                    Ok(file) => created.push(file),
                    Err(IdentityError::AppearedDuringInitialization { path }) => {
                        appeared = Some(path);
                        continue;
                    }
                    Err(error) => return Err(InitError::new(error, created)),
                }
            }
        }

        if matches!(controllers_action, ControllersAction::Create) {
            let bytes = match document::serialize_controllers() {
                Ok(bytes) => bytes,
                Err(error) => return Err(InitError::new(error, created)),
            };
            match write::create_missing(root, CONTROLLERS_FILE, &bytes) {
                Ok(file) => created.push(file),
                Err(IdentityError::AppearedDuringInitialization { path }) => {
                    appeared = Some(path);
                    continue;
                }
                Err(error) => return Err(InitError::new(error, created)),
            }
        }

        let Some(fingerprint) = fingerprint else {
            return Err(InitError::new(
                IdentityError::MissingKeyArchive {
                    path: root.path().join(KEY_ARCHIVE_FILE),
                },
                created,
            ));
        };
        return Ok(Startup {
            identity: Identity::initialized(fingerprint),
            created,
            discarded_temporaries,
        });
    }

    Err(InitError::new(
        IdentityError::AppearedDuringInitialization {
            path: appeared.unwrap_or_else(|| root.path().join(IDENTITY_FILE)),
        },
        created,
    ))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum IdentityAction {
    Keep,
    Create,
    Migrate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ControllersAction {
    Keep,
    Create,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Presence {
    Absent,
    Initial,
}

impl Presence {
    fn component_state(self) -> ComponentState {
        match self {
            Presence::Absent => ComponentState::Absent,
            Presence::Initial => ComponentState::Initial,
        }
    }

    fn missing_component(self) -> Option<Component> {
        match self {
            Presence::Absent => Some(Component::Identity),
            Presence::Initial => None,
        }
    }
}

/// L'archivio inutilizzabile è un rifiuto consumato subito: nessun materiale
/// viene rigenerato e nessun file viene toccato.
fn prepare(observation: Observation, component: Component) -> Result<Presence, IdentityError> {
    match observation {
        Observation::Absent => Ok(Presence::Absent),
        Observation::Initial | Observation::Initialized | Observation::Registered => {
            Ok(Presence::Initial)
        }
        Observation::NonInitial { detail } => Err(IdentityError::NonInitial { component, detail }),
        Observation::Unusable(error) => Err(error),
    }
}

fn observe_identity(root: &VerifiedRoot) -> Observation {
    let path = root.path().join(IDENTITY_FILE);
    let bytes = match read_bounded(root, IDENTITY_FILE) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Observation::Absent,
        Err(error) => return Observation::Unusable(error),
    };
    match document::parse_identity(&bytes) {
        document::ParsedIdentity::Initial => Observation::Initial,
        document::ParsedIdentity::Initialized => Observation::Initialized,
        document::ParsedIdentity::NonInitial { detail } => Observation::NonInitial { detail },
        document::ParsedIdentity::UnsupportedSchema { schema_version } => {
            Observation::Unusable(IdentityError::UnsupportedSchema {
                path,
                schema_version,
            })
        }
        document::ParsedIdentity::Invalid { detail } => {
            Observation::Unusable(IdentityError::InvalidDocument { path, detail })
        }
    }
}

fn observe_controllers(root: &VerifiedRoot) -> Observation {
    let path = root.path().join(CONTROLLERS_FILE);
    let bytes = match read_bounded(root, CONTROLLERS_FILE) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Observation::Absent,
        Err(error) => return Observation::Unusable(error),
    };
    match document::parse_controllers(&bytes) {
        document::ParsedControllers::Initial => Observation::Initial,
        document::ParsedControllers::Registered => Observation::Registered,
        document::ParsedControllers::NonInitial { detail } => Observation::NonInitial { detail },
        document::ParsedControllers::UnsupportedSchema { schema_version } => {
            Observation::Unusable(IdentityError::UnsupportedSchema {
                path,
                schema_version,
            })
        }
        document::ParsedControllers::Invalid { detail } => {
            Observation::Unusable(IdentityError::InvalidDocument { path, detail })
        }
    }
}

/// Legge un file della radice con le primitive verificate, entro il limite.
fn read_bounded(root: &VerifiedRoot, name: &str) -> Result<Option<Vec<u8>>, IdentityError> {
    let path = root.path().join(name);
    let file = match root.open_file(OsStr::new(name)) {
        Ok(file) => file,
        Err(PlatformError::FileAbsent { .. }) => return Ok(None),
        Err(error) => return Err(IdentityError::Protection(error)),
    };

    let mut buffer = Vec::new();
    let mut reader = file.take(MAX_IDENTITY_BYTES + 1);
    reader
        .read_to_end(&mut buffer)
        .map_err(|source| IdentityError::Read { path, source })?;
    if u64::try_from(buffer.len()).unwrap_or(u64::MAX) > MAX_IDENTITY_BYTES {
        return Err(IdentityError::TooLarge {
            path: root.path().join(name),
            limit: MAX_IDENTITY_BYTES,
        });
    }
    Ok(Some(buffer))
}
