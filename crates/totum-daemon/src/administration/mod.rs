//! Amministrazione locale dell'hub (D10).
//!
//! Il modulo collega soltanto file, journal e conferme: non apre canali, non
//! parla il protocollo e non esegue comandi remoti. L'amministrazione opera
//! sulla radice già verificata e ancorata, con il lock esclusivo acquisito
//! prima dell'apertura; per questo i comandi che modificano lo stato richiedono
//! che il daemon residente non sia in esecuzione.
//!
//! Ogni modifica applicata è un punto di commit sul proprio file, scritto con
//! un temporaneo protetto e una sostituzione atomica secondo [[`Durability`]].
//! Dopo il commit viene pubblicato nel journal, nel dominio `stream`, un evento
//! già redatto destinato all'hub: `controllerChanged` per nome, grant, revoca,
//! policy e per l'abilitazione del controller di prova locale (M3.1),
//! `adapterChanged` per l'abilitazione di un adapter e, da AD-054, per la sua
//! rimozione. Se
//! la pubblicazione fallisce la modifica resta applicata: l'errore lo dichiara.
//!
//! Conferme: revoca e riduzione dei grant non ne richiedono, un ampliamento dei
//! grant, un allentamento della policy, l'abilitazione di un adapter e quella
//! del controller di prova locale sono rifiutati senza [`Confirmation::Confirmed`].
//! Gli eventi non contengono percorsi, prompt, impronte o altri contenuti.
//!
//! Il controller di prova locale `local-test` (M3.1) si attiva con
//! [`Administration::enable_local_test`] e si disattiva con
//! [`Administration::disable_local_test`], con nome e grant fissi. L'altra
//! voce che l'amministrazione può inserire è quella nata dal pairing (D12
//! P3), con [`Administration::register_paired`]: inserimento idempotente per
//! identificativo, con i grant scelti nella cerimonia (AD-071) e in attesa —
//! `pending` — del primo contatto del telefono (AD-070). Ogni altra voce resta
//! fuori: l'inserimento libero appartiene soltanto all'amministrazione locale.
//!
//! D13 P3 aggiunge due scritture che **non** sono modifiche amministrative:
//! [`Administration::prepare_delivery`] crea e persiste la credenziale del
//! relay prima che il canale la consegni, e
//! [`Administration::record_first_contact`] fissa il primo contatto. Entrambe
//! non avanzano la revisione dei grant e non pubblicano eventi; sono riservate
//! al canale e non hanno un comando. Da AD-070 il primo contatto attiva una
//! voce `pending`, [`Administration::expire_pending`] revoca quelle scadute e
//! [`upgrade_registry`] porta alla versione corrente un registro precedente,
//! ritirando le voci mai contattate che scriveva.
//!
//! Dal D16 (AD-058) ogni modifica amministrativa che ha cambiato qualcosa è
//! anche scritta nel log della radice come `admin.changed`, con l'identificativo
//! dell'adapter o del controller: una traccia di chi ha cambiato cosa, senza
//! percorsi né contenuti. Il log è best-effort — la modifica è già scritta e
//! pubblicata, e un log che non si apre o non si scrive è soltanto segnalato
//! su standard error — e la revoca non passa da qui: nel residente è il thread
//! dell'hub a scrivere `controller.revoked`.
//!
//! N2 (AD-059) aggiunge i progetti consentiti, `projects.json`: l'elenco
//! locale delle cartelle in cui un telefono può avviare un agente, scritto a
//! daemon fermo da [`Administration::add_project`] e
//! [`Administration::remove_project`]. Aggiungere è un ampliamento e richiede
//! [`Confirmation::Confirmed`]; ogni modifica pubblica l'evento redatto
//! `projectChanged` con il solo identificativo del progetto. Lo stesso passo
//! porta nello schema 4 del registro l'insieme `actions` dei grant, che si
//! concede con `totum controllers grants --actions`: è un ampliamento e
//! richiede la conferma come gli altri.
//!
//! N7 (AD-059) porta le stesse due funzioni nel daemon acceso: il thread
//! dell'hub le chiama sotto il lock di processo [`exclusive`], con
//! [`Administration::with_log`] — il log del processo residente, che è l'unico
//! a scrivere la radice —, e [`ProjectApplied::projects`] gli consegna l'elenco
//! com'è rimasto scritto, senza rileggere il file.

use std::collections::hash_map::RandomState;
use std::ffi::OsStr;
use std::fmt;
use std::hash::{BuildHasher, Hasher};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use totum_contract::ProjectId;
use totum_contract::surface_b::ControllerAction;

use crate::controller_registry::{
    self, Change, ControllerState, PENDING_TTL_MS, RELAY_CREDENTIAL_BYTES, Registry, RegistryError,
};
use crate::diagnostics::events::{self, Change as AdminChange, Event, EventLog};
use crate::journal::{Journal, JournalError};
use crate::platform::{
    self, Consumer, DirectorySync, PlatformError, RootClaim, SharedRoot, VerifiedRoot,
};
use crate::streaming::{self, Destination, StreamError, StreamEvent, StreamEventId};

mod adapters;
mod policy;
mod projects;

pub use crate::controller_registry::ControllerGrants;

pub use adapters::{
    ADAPTERS_FILE, ADAPTERS_SCHEMA_VERSION, ADAPTERS_SCHEMA_VERSION_PRODUCT, ADMITTED_ADAPTERS,
    AdapterChange, AdapterEntry, Adapters, AgentStatus, CLAUDE_CODE_ADAPTER, GEMINI_CLI_ADAPTER,
    MAX_ARGUMENT_BYTES, MAX_ARGUMENTS, MAX_PROGRAM_CHARS, REFERENCE_ADAPTER, ZCODE_ADAPTER,
    admitted_names, agents, declared_identity,
};
pub use policy::{
    AdminPolicy, POLICY_FILE, POLICY_SCHEMA_VERSION, parse_request_kind, parse_risk_class,
    request_kind_name, risk_class_name,
};
pub use projects::{
    MAX_LABEL_CHARS, MAX_PATH_BYTES, MAX_PROJECTS, MAX_PROJECTS_DOCUMENT_BYTES, PROJECTS_FILE,
    PROJECTS_SCHEMA_VERSION, Project, ProjectChange, ProjectChangeKind, Projects, is_project_id,
    project_id_for, resolve_directory,
};

/// Serializza nel processo le scritture del registro dei controller e, da N7
/// (AD-059), dell'elenco dei progetti.
///
/// Lo slot [`Consumer::Administration`] esclude due amministrazioni aperte
/// insieme, ma un secondo tentativo fallirebbe con [`AdminError::AlreadyOpen`]
/// invece di attendere. Nel daemon residente scrivono il registro la prima
/// consegna del canale (D13 P3), il commit del pairing (D12 P6) e la revoca dal
/// canale amministrativo (D14), e dall'N7 il thread dell'hub cambia l'elenco
/// dei progetti: ciascuno prende questo lock prima di aprire
/// l'amministrazione, così si attendono a vicenda. Il lock è tenuto soltanto
/// per la durata della scrittura e mai durante un'attesa di rete.
pub(crate) fn exclusive() -> std::sync::MutexGuard<'static, ()> {
    static EXCLUSIVE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    EXCLUSIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Limite di lettura di un documento amministrato: 64 KiB.
pub const MAX_DOCUMENT_BYTES: u64 = 64 * 1024;

/// Namespace riservato ai temporanei dell'amministrazione.
const TEMP_PREFIX: &str = ".admin.";
const TEMP_SUFFIX: &str = ".tmp";
const MAX_TEMP_ATTEMPTS: u32 = 16;

/// Conferma esplicita per le operazioni che ampliano capacità.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Confirmation {
    /// L'utente ha confermato l'operazione ad alto impatto.
    Confirmed,
    /// Nessuna conferma esplicita.
    Missing,
}

impl Confirmation {
    /// Traduce la presenza della conferma sulla riga di comando.
    pub fn from_flag(confirmed: bool) -> Self {
        if confirmed {
            Confirmation::Confirmed
        } else {
            Confirmation::Missing
        }
    }

    /// Indica se manca la conferma.
    pub fn is_missing(self) -> bool {
        matches!(self, Confirmation::Missing)
    }
}

/// Garanzia di durabilità offerta dalla scrittura del documento.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Durability {
    /// La voce di directory è stata sincronizzata.
    Synced,
    /// La piattaforma non offre la sincronizzazione della voce.
    Unknown,
}

/// Esito della preparazione della prima consegna sul canale (D13 P3).
#[derive(Clone, Eq, PartialEq)]
pub(crate) struct DeliveryPreparation {
    /// Credenziale del relay, persistita quando questo valore esiste.
    pub credential: String,
    /// Vero quando `firstContact` è ancora assente.
    pub first_delivery: bool,
    /// Revisione complessiva dei grant al momento della preparazione.
    pub grant_revision: u64,
    /// Grant correnti della voce.
    pub grants: ControllerGrants,
}

impl fmt::Debug for DeliveryPreparation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DeliveryPreparation")
            .field("credential", &"<redatta>")
            .field("first_delivery", &self.first_delivery)
            .field("grant_revision", &self.grant_revision)
            .field("grants", &self.grants)
            .finish()
    }
}

/// Esito della registrazione del primo contatto (D13 P3).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FirstContactRecorded {
    /// Vero quando questa chiamata ha scritto l'istante.
    pub newly: bool,
    /// Vero quando la voce era `pending` e questa chiamata l'ha attivata
    /// (AD-070).
    pub activated: bool,
}

/// Esito di una modifica al registro dei controller.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegistryApplied {
    /// Modifica in memoria, anche quando non ha cambiato nulla.
    pub change: Change,
    /// La voce `pending` con la stessa chiave che un inserimento ha revocato
    /// prima di scrivere quella nuova (AD-070): il suo evento — `revoked` — è
    /// pubblicato nel journal prima di quello della voce nuova, con la
    /// revisione che la revoca ha lasciato. Assente in ogni altro caso.
    pub replaced: Option<Change>,
    /// Durabilità del commit; assente per una richiesta identica.
    pub durability: Option<Durability>,
    /// Sequenza dell'evento pubblicato nel journal.
    pub event_seq: Option<u64>,
}

/// Esito dell'aggiornamento in avanti del registro.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RegistryUpgrade {
    /// Vero quando il documento è stato riscritto nella versione corrente.
    pub migrated: bool,
    /// Vero quando la riscrittura ha portato a `pending` voci `active` mai
    /// contattate (AD-070).
    pub retired: bool,
    /// Durabilità della riscrittura; assente quando nulla è cambiato.
    pub durability: Option<Durability>,
}

/// Esito di una modifica della policy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PolicyApplied {
    /// Falso quando la policy era già identica.
    pub changed: bool,
    /// Durabilità del commit; assente per una policy identica.
    pub durability: Option<Durability>,
    /// Sequenza dell'evento pubblicato nel journal.
    pub event_seq: Option<u64>,
}

/// Esito di una modifica degli adapter abilitati.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdapterApplied {
    /// Modifica in memoria.
    pub change: AdapterChange,
    /// Durabilità del commit; assente per una voce identica.
    pub durability: Option<Durability>,
    /// Sequenza dell'evento pubblicato nel journal.
    pub event_seq: Option<u64>,
}

/// Esito di una modifica ai progetti consentiti (N2).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectApplied {
    /// Modifica in memoria, anche quando non ha cambiato nulla.
    pub change: ProjectChange,
    /// Durabilità del commit; assente per una richiesta identica.
    pub durability: Option<Durability>,
    /// Sequenza dell'evento pubblicato nel journal.
    pub event_seq: Option<u64>,
    /// L'elenco com'è rimasto scritto (N7): è quello che la modifica ha
    /// serializzato, o quello già in vigore per una richiesta identica. Il
    /// residente lo consegna all'hub, che ne è l'unico proprietario, senza
    /// rileggere il file.
    pub projects: Projects,
}

/// Errore dell'amministrazione locale.
#[derive(Debug)]
pub enum AdminError {
    /// Errore delle primitive di piattaforma.
    Platform(PlatformError),
    /// Registro non interpretabile.
    Registry(RegistryError),
    /// Policy non valida.
    Policy {
        /// Dettaglio del controllo fallito.
        detail: String,
    },
    /// Adapter non validi.
    Adapters {
        /// Dettaglio del controllo fallito.
        detail: String,
    },
    /// Progetti consentiti non validi (N2): documento, percorso o etichetta.
    Projects {
        /// Dettaglio del controllo fallito.
        detail: String,
    },
    /// Journal non scrivibile.
    Journal(JournalError),
    /// Pubblicazione dell'evento fallita dopo il commit.
    Stream(StreamError),
    /// Lettura o scrittura fallita.
    Io {
        /// Percorso interessato.
        path: PathBuf,
        /// Errore del sistema operativo.
        source: std::io::Error,
    },
    /// L'amministrazione è già aperta sulla stessa radice.
    AlreadyOpen {
        /// Percorso della radice.
        path: PathBuf,
    },
    /// Documento oltre il limite di lettura.
    TooLarge {
        /// Percorso interessato.
        path: PathBuf,
        /// Limite applicato.
        limit: u64,
    },
    /// Contenuto valido ma non gestibile da questo incremento.
    Unusable {
        /// Nome del file.
        file: String,
        /// Dettaglio dello stato.
        detail: String,
    },
    /// Schema futuro non compreso.
    UnsupportedSchema {
        /// Nome del file.
        file: String,
        /// Versione trovata.
        schema_version: u64,
    },
    /// L'operazione richiede una conferma esplicita.
    ConfirmationRequired {
        /// Nome dell'operazione.
        operation: &'static str,
    },
    /// Nessun temporaneo libero nel namespace riservato.
    TemporaryCollision {
        /// Nome del documento di destinazione.
        name: String,
    },
}

impl fmt::Display for AdminError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AdminError::Platform(error) => write!(formatter, "{error}"),
            AdminError::Registry(error) => write!(formatter, "{error}"),
            AdminError::Policy { detail } => write!(formatter, "policy non valida: {detail}"),
            AdminError::Adapters { detail } => write!(formatter, "adapter non validi: {detail}"),
            AdminError::Projects { detail } => {
                write!(formatter, "progetti non validi: {detail}")
            }
            AdminError::Journal(error) => write!(formatter, "journal non scrivibile: {error}"),
            AdminError::Stream(error) => {
                write!(
                    formatter,
                    "modifica applicata, evento non pubblicato: {error}"
                )
            }
            AdminError::Io { path, source } => {
                write!(formatter, "{}: {source}", path.display())
            }
            AdminError::AlreadyOpen { path } => {
                write!(
                    formatter,
                    "amministrazione già aperta su {}",
                    path.display()
                )
            }
            AdminError::TooLarge { path, limit } => {
                write!(
                    formatter,
                    "{} oltre il limite di {limit} byte",
                    path.display()
                )
            }
            AdminError::Unusable { file, detail } => write!(formatter, "{file}: {detail}"),
            AdminError::UnsupportedSchema {
                file,
                schema_version,
            } => write!(formatter, "{file}: schema {schema_version} non compreso"),
            AdminError::ConfirmationRequired { operation } => {
                write!(formatter, "conferma esplicita richiesta per {operation}")
            }
            AdminError::TemporaryCollision { name } => {
                write!(formatter, "nessun temporaneo libero per {name}")
            }
        }
    }
}

impl std::error::Error for AdminError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            AdminError::Platform(error) => Some(error),
            AdminError::Registry(error) => Some(error),
            AdminError::Journal(error) => Some(error),
            AdminError::Stream(error) => Some(error),
            AdminError::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl From<PlatformError> for AdminError {
    fn from(error: PlatformError) -> Self {
        AdminError::Platform(error)
    }
}

impl From<RegistryError> for AdminError {
    fn from(error: RegistryError) -> Self {
        AdminError::Registry(error)
    }
}

/// Amministrazione locale su una radice bloccata e condivisa.
#[derive(Debug)]
pub struct Administration {
    /// La radice bloccata: dopo una modifica applicata è dove si apre il log
    /// per scriverla (D16), sotto lo stesso lock.
    shared: SharedRoot,
    claim: RootClaim,
    /// Il log del processo residente (N7): quando c'è, la modifica applicata è
    /// affidata al suo thread — l'oggetto del log è suo e non si può aprire
    /// una seconda volta —; quando manca, come dalla CLI e dall'applicazione a
    /// daemon fermo, si apre e si chiude qui sotto lo stesso lock.
    log: Option<EventLog>,
}

impl Administration {
    /// Occupa lo slot dell'amministrazione sulla radice.
    pub fn open(root: &SharedRoot) -> Result<Self, AdminError> {
        let path = root.path().to_path_buf();
        let claim = root
            .claim(Consumer::Administration)
            .ok_or(AdminError::AlreadyOpen { path })?;
        Ok(Self {
            shared: root.clone(),
            claim,
            log: None,
        })
    }

    /// Scrive la traccia nel log del processo residente (N7), invece di aprire
    /// il log della radice: è per il daemon acceso, il cui thread dell'hub è
    /// l'unico a scrivere l'elenco dei progetti.
    pub fn with_log(mut self, log: EventLog) -> Self {
        self.log = Some(log);
        self
    }

    /// La traccia di una modifica applicata (D16): al thread del log del
    /// processo, se c'è, altrimenti al log della radice sotto lo stesso lock.
    fn note(&self, event: Event) {
        match &self.log {
            Some(log) => log.record(event),
            None => events::note_here(&self.shared, &event),
        }
    }

    /// Radice ancorata su cui opera l'amministrazione.
    pub fn path(&self) -> &Path {
        self.root().path()
    }

    /// Registro corrente; un contenitore iniziale o assente è vuoto.
    pub fn registry(&self) -> Result<Registry, AdminError> {
        load_registry(self.root())
    }

    /// Policy corrente; un file assente vale la policy conservativa.
    pub fn policy(&self) -> Result<AdminPolicy, AdminError> {
        load_policy(self.root())
    }

    /// Adapter abilitati; un file assente è un insieme vuoto.
    pub fn adapters(&self) -> Result<Adapters, AdminError> {
        load_adapters(self.root())
    }

    /// Progetti consentiti (N2); un file assente è un elenco vuoto.
    pub fn projects(&self) -> Result<Projects, AdminError> {
        load_projects(self.root())
    }

    /// Rinomina un controller. Il nome del controller di prova locale è fisso.
    /// La modifica applicata è scritta nel log (D16).
    pub fn rename(
        &self,
        id: &str,
        name: &str,
        journal: &mut Journal,
    ) -> Result<RegistryApplied, AdminError> {
        controller_registry::check_fixed(id)?;
        let mut registry = load_registry(self.root())?;
        let change = registry.rename(id, name)?;
        self.commit_registry_noted(registry, change, journal, || {
            AdminChange::Controller(id.to_owned())
        })
    }

    /// Sostituisce i grant di un controller attivo.
    ///
    /// Un ampliamento richiede [`Confirmation::Confirmed`]; una riduzione no.
    /// I grant del controller di prova locale sono fissi. La modifica
    /// applicata è scritta nel log (D16).
    pub fn set_grants(
        &self,
        id: &str,
        grants: ControllerGrants,
        confirmation: Confirmation,
        journal: &mut Journal,
    ) -> Result<RegistryApplied, AdminError> {
        controller_registry::check_fixed(id)?;
        let mut registry = load_registry(self.root())?;
        let current = registry
            .get(id)
            .ok_or_else(|| RegistryError::Unknown { id: id.to_owned() })?;
        if current.grants == grants {
            return Ok(RegistryApplied {
                change: Change {
                    controller: id.to_owned(),
                    kind: controller_registry::ChangeKind::GrantsChanged,
                    grant_revision: registry.grant_revision(),
                    changed: false,
                },
                replaced: None,
                durability: None,
                event_seq: None,
            });
        }
        let widens = !current.grants.contains(&grants);
        if widens && confirmation.is_missing() {
            return Err(AdminError::ConfirmationRequired {
                operation: "l'ampliamento dei grant",
            });
        }
        let change = registry.set_grants(id, grants)?;
        self.commit_registry_noted(registry, change, journal, || {
            AdminChange::Controller(id.to_owned())
        })
    }

    /// Inserisce la voce nata da un pairing (D12 P3, AD-070), in modo
    /// idempotente.
    ///
    /// La voce nasce `pending`, con i grant scelti nella cerimonia (AD-071) e
    /// la scadenza data, e si attiva al primo contatto del telefono sul canale.
    /// Una voce già presente con lo stesso nome, ancora in attesa con gli
    /// stessi grant, la stessa chiave e la stessa scadenza è un inserimento già
    /// avvenuto e non cambia nulla; una voce diversa con lo stesso
    /// identificativo è un conflitto e non viene toccata. Se un'altra voce
    /// `pending` porta la stessa chiave, è revocata: il registro è scritto una
    /// volta sola, il journal riceve `controllerChanged` `revoked` per quella
    /// e `paired` per la nuova, e nel log la prima è `controller.revoked`.
    /// Non richiede conferma: la conferma della cerimonia è già avvenuta, con
    /// i grant davanti agli occhi dell'utente.
    pub(crate) fn register_paired(
        &self,
        id: &str,
        name: &str,
        public_key: Option<&str>,
        grants: &ControllerGrants,
        pending_expires_at_ms: u64,
        journal: &mut Journal,
    ) -> Result<RegistryApplied, AdminError> {
        let mut registry = load_registry(self.root())?;
        if let Some(existing) = registry.get(id) {
            // La stessa voce scritta da un commit precedente dello stesso
            // record — ancora in attesa, con qualsiasi scadenza, o già attiva
            // dopo il primo contatto — è il commit già applicato: la
            // riconciliazione non la tratta come un conflitto.
            let intact = matches!(
                existing.state,
                ControllerState::Pending | ControllerState::Active
            ) && existing.name == name
                && existing.grants == *grants
                && existing.public_key.as_deref() == public_key;
            let _ = pending_expires_at_ms;
            if intact {
                return Ok(RegistryApplied {
                    change: Change {
                        controller: id.to_owned(),
                        kind: controller_registry::ChangeKind::Paired,
                        grant_revision: registry.grant_revision(),
                        changed: false,
                    },
                    replaced: None,
                    durability: None,
                    event_seq: None,
                });
            }
            return Err(AdminError::Registry(RegistryError::Duplicate {
                id: id.to_owned(),
            }));
        }
        let paired =
            registry.insert_paired(id, name, public_key, grants.clone(), pending_expires_at_ms)?;
        if let Some(replaced) = &paired.replaced {
            self.note(Event::ControllerRevoked(replaced.controller.clone()));
        }
        self.commit_registry_replacing(registry, paired, journal)
    }

    /// Revoca ogni voce `pending` la cui scadenza è passata (AD-070), con il
    /// percorso della revoca: `controllerChanged` `revoked` nel journal, una
    /// scrittura per voce. Il registro è letto senza lock e aperto soltanto se
    /// c'è qualcosa da revocare: il residente lo chiama a ogni giro periodico.
    /// Restituisce gli identificatori delle voci che erano ancora in attesa e
    /// sono state revocate: è chi chiama a scriverle nel log del processo come
    /// `controller.revoked`, perché il log è di quel thread.
    pub fn expire_pending(
        shared: &SharedRoot,
        now_ms: u64,
        journal: &mut Journal,
    ) -> Result<Vec<String>, AdminError> {
        let root = shared.verified_root();
        let expired: Vec<String> = load_registry(root)?
            .pending_expired(now_ms)
            .map(|controller| controller.id.clone())
            .collect();
        let mut revoked = Vec::new();
        if expired.is_empty() {
            return Ok(revoked);
        }
        let administration = Self::open(shared)?;
        for id in expired {
            // Come la revoca dal canale: un evento che il journal non ha
            // accettato dopo la scrittura non annulla la revoca, che il
            // registro riletto conferma.
            let changed = match administration.revoke(&id, journal) {
                Ok(applied) => applied.change.changed,
                Err(AdminError::Stream(_)) => administration
                    .registry()?
                    .get(&id)
                    .is_some_and(|controller| controller.state == ControllerState::Revoked),
                Err(error) => return Err(error),
            };
            if changed {
                revoked.push(id);
            }
        }
        Ok(revoked)
    }

    /// Prepara la prima consegna sul canale del controller (D13 P3).
    ///
    /// Se la voce non porta ancora la credenziale del relay, ne genera 32 byte
    /// casuali e la persiste **prima** che questo valore venga restituito:
    /// chi riceve [`DeliveryPreparation`] può inviarla, e la credenziale non
    /// esce mai dall'hub prima di essere persistita. La credenziale non è un
    /// permesso: la revisione dei grant non avanza e nessun evento di journal
    /// viene pubblicato. Una voce assente o revocata è un errore.
    pub(crate) fn prepare_delivery(
        &self,
        id: &str,
        now_ms: u64,
    ) -> Result<DeliveryPreparation, AdminError> {
        let mut registry = load_registry(self.root())?;
        let controller = registry
            .get(id)
            .ok_or_else(|| RegistryError::Unknown { id: id.to_owned() })?;
        if !controller.accepts_contact(now_ms) {
            return Err(AdminError::Registry(RegistryError::Revoked {
                id: id.to_owned(),
            }));
        }
        let credential = match controller.relay_credential.clone() {
            Some(credential) => credential,
            None => {
                let mut material = [0u8; RELAY_CREDENTIAL_BYTES];
                platform::random_bytes(&mut material)?;
                let credential = controller_registry::hex_lower(&material);
                registry.set_relay_credential(id, &credential)?;
                let bytes = controller_registry::serialize(&registry)?;
                write_document(self.root(), controller_registry::CONTROLLERS_FILE, &bytes)?;
                credential
            }
        };
        let controller = registry
            .get(id)
            .expect("la voce è stata trovata poco sopra");
        Ok(DeliveryPreparation {
            credential,
            first_delivery: controller.first_contact.is_none(),
            grant_revision: registry.grant_revision(),
            grants: controller.grants.clone(),
        })
    }

    /// Registra il primo contatto sul canale (D13 P3) e attiva la voce
    /// (AD-070): una `pending` diventa `active`.
    ///
    /// La prima scrittura vince: un `firstContact` già presente non viene
    /// riscritto. La revisione dei grant non avanza
    /// e nessun evento di journal viene pubblicato. Una voce assente, revocata
    /// o in attesa scaduta è un errore.
    pub(crate) fn record_first_contact(
        &self,
        id: &str,
        now_ms: u64,
    ) -> Result<FirstContactRecorded, AdminError> {
        let mut registry = load_registry(self.root())?;
        let controller = registry
            .get(id)
            .ok_or_else(|| RegistryError::Unknown { id: id.to_owned() })?;
        if !controller.accepts_contact(now_ms) {
            return Err(AdminError::Registry(RegistryError::Revoked {
                id: id.to_owned(),
            }));
        }
        if controller.first_contact.is_some() {
            return Ok(FirstContactRecorded {
                newly: false,
                activated: false,
            });
        }
        let activated = controller.state == ControllerState::Pending;
        registry.set_first_contact(id, now_ms)?;
        let bytes = controller_registry::serialize(&registry)?;
        write_document(self.root(), controller_registry::CONTROLLERS_FILE, &bytes)?;
        Ok(FirstContactRecorded {
            newly: true,
            activated,
        })
    }

    /// Revoca un controller; non richiede conferma. Per il controller di prova
    /// locale equivale a disabilitarlo.
    pub fn revoke(&self, id: &str, journal: &mut Journal) -> Result<RegistryApplied, AdminError> {
        if controller_registry::is_local_test(id) {
            return self.disable_local_test(journal);
        }
        let mut registry = load_registry(self.root())?;
        let change = registry.revoke(id)?;
        self.commit_registry(registry, change, journal)
    }

    /// Abilita il controller di prova locale (M3.1) con nome e grant fissi.
    ///
    /// L'abilitazione è un ampliamento e richiede [`Confirmation::Confirmed`]:
    /// senza, nulla cambia e nessun evento viene pubblicato. Una voce già
    /// attiva e integra — nome e grant fissi — non cambia nulla, anche senza
    /// conferma. Una voce attiva ma alterata, con nome o grant diversi da
    /// quelli fissi (M3.2), è ripristinata ai valori fissi: è un cambio, richiede
    /// la conferma e pubblica `controllerChanged` con il tipo `enabled`, come
    /// la creazione e il ritorno da una revoca. È l'unico controller che può
    /// tornare attivo dopo una revoca.
    pub fn enable_local_test(
        &self,
        confirmation: Confirmation,
        journal: &mut Journal,
    ) -> Result<RegistryApplied, AdminError> {
        let mut registry = load_registry(self.root())?;
        let change = registry.enable_local_test()?;
        if !change.changed {
            return Ok(RegistryApplied {
                change,
                replaced: None,
                durability: None,
                event_seq: None,
            });
        }
        if confirmation.is_missing() {
            return Err(AdminError::ConfirmationRequired {
                operation: "l'abilitazione del controller local-test",
            });
        }
        self.commit_registry_noted(registry, change, journal, || {
            AdminChange::Controller(controller_registry::LOCAL_TEST_ID.to_owned())
        })
    }

    /// Disabilita il controller di prova locale (M3.1): lo revoca e pubblica
    /// `controllerChanged` con il tipo `revoked`. Non richiede conferma; una
    /// voce assente o già revocata non cambia nulla. La disabilitazione
    /// applicata è scritta nel log (D16).
    pub fn disable_local_test(&self, journal: &mut Journal) -> Result<RegistryApplied, AdminError> {
        let mut registry = load_registry(self.root())?;
        let change = registry.disable_local_test()?;
        self.commit_registry_noted(registry, change, journal, || {
            AdminChange::Controller(controller_registry::LOCAL_TEST_ID.to_owned())
        })
    }

    /// Sostituisce la policy.
    ///
    /// Un allentamento richiede [`Confirmation::Confirmed`]; una policy più
    /// severa o identica no. La modifica applicata è scritta nel log (D16).
    pub fn set_policy(
        &self,
        next: AdminPolicy,
        confirmation: Confirmation,
        journal: &mut Journal,
    ) -> Result<PolicyApplied, AdminError> {
        let current = load_policy(self.root())?;
        if current == next {
            return Ok(PolicyApplied {
                changed: false,
                durability: None,
                event_seq: None,
            });
        }
        if current.widens(&next) && confirmation.is_missing() {
            return Err(AdminError::ConfirmationRequired {
                operation: "l'allentamento della policy",
            });
        }
        let bytes = policy::serialize(&next)?;
        let durability = write_document(self.root(), POLICY_FILE, &bytes)?;
        let event_seq = publish_controller_change(journal, None, "policyChanged", 0)?;
        events::note_here(&self.shared, &Event::AdminChanged(AdminChange::Policy));
        Ok(PolicyApplied {
            changed: true,
            durability: Some(durability),
            event_seq: Some(event_seq),
        })
    }

    /// Abilita un adapter ammesso con il percorso e gli argomenti indicati.
    ///
    /// L'abilitazione richiede [`Confirmation::Confirmed`]: aggiunge capacità
    /// osservabile agli altri controller attraverso l'evento pubblicato. La
    /// prima voce diversa dal riferimento porta il documento allo schema 2.
    /// L'abilitazione applicata è scritta nel log (D16).
    pub fn enable_adapter(
        &self,
        name: &str,
        program: &str,
        arguments: &[String],
        confirmation: Confirmation,
        journal: &mut Journal,
    ) -> Result<AdapterApplied, AdminError> {
        let mut adapters = load_adapters(self.root())?;
        let change = adapters.enable(name, program, arguments)?;
        if !change.changed {
            return Ok(AdapterApplied {
                change,
                durability: None,
                event_seq: None,
            });
        }
        if confirmation.is_missing() {
            return Err(AdminError::ConfirmationRequired {
                operation: "l'abilitazione di un adapter",
            });
        }
        let bytes = adapters::serialize(&adapters)?;
        let durability = write_document(self.root(), ADAPTERS_FILE, &bytes)?;
        let payload = serde_json::to_string(&AdapterChangedEvent {
            schema_version: 1,
            kind: "adapterChanged",
            adapter: &change.name,
            revision: change.revision,
            change: None,
        })
        .map_err(|_| AdminError::Adapters {
            detail: "evento non codificabile".to_owned(),
        })?;
        let event_seq = publish_event(journal, payload)?;
        events::note_here(
            &self.shared,
            &Event::AdminChanged(AdminChange::Adapter(change.name.clone())),
        );
        Ok(AdapterApplied {
            change,
            durability: Some(durability),
            event_seq: Some(event_seq),
        })
    }

    /// Toglie un adapter abilitato (AD-054): l'inverso di
    /// [`Administration::enable_adapter`].
    ///
    /// Non richiede conferma: toglie capacità, non la aggiunge. Pubblica
    /// `adapterChanged` con la revisione della voce tolta; una voce assente
    /// non cambia nulla e non pubblica alcun evento. La rimozione applicata è
    /// scritta nel log (D16).
    pub fn disable_adapter(
        &self,
        name: &str,
        journal: &mut Journal,
    ) -> Result<AdapterApplied, AdminError> {
        let mut adapters = load_adapters(self.root())?;
        let change = adapters.disable(name)?;
        if !change.changed {
            return Ok(AdapterApplied {
                change,
                durability: None,
                event_seq: None,
            });
        }
        let bytes = adapters::serialize(&adapters)?;
        let durability = write_document(self.root(), ADAPTERS_FILE, &bytes)?;
        let payload = serde_json::to_string(&AdapterChangedEvent {
            schema_version: 1,
            kind: "adapterChanged",
            adapter: &change.name,
            revision: change.revision,
            change: Some("removed"),
        })
        .map_err(|_| AdminError::Adapters {
            detail: "evento non codificabile".to_owned(),
        })?;
        let event_seq = publish_event(journal, payload)?;
        events::note_here(
            &self.shared,
            &Event::AdminChanged(AdminChange::Adapter(change.name.clone())),
        );
        Ok(AdapterApplied {
            change,
            durability: Some(durability),
            event_seq: Some(event_seq),
        })
    }

    /// Aggiunge una cartella ai progetti consentiti (N2, AD-059): da lì un
    /// telefono con l'azione `startSession` può avviare un agente, quindi è
    /// un ampliamento e richiede [`Confirmation::Confirmed`].
    ///
    /// Il percorso è risolto con [`resolve_directory`] — assoluto, cartella
    /// esistente, canonico — prima di toccare lo stato: un percorso o
    /// un'etichetta non validi sono rifiutati anche senza conferma. La stessa
    /// cartella già in elenco non cambia nulla e non chiede conferma; senza
    /// conferma nulla è scritto, nemmeno il file. La modifica applicata
    /// pubblica `projectChanged` con `added` — destinazione il progetto, mai
    /// il percorso — ed è scritta nel log (D16) col solo identificativo. A
    /// daemon fermo vale dal prossimo avvio; chiamata dal thread dell'hub del
    /// residente (N7), vale subito.
    pub fn add_project(
        &self,
        path: &str,
        label: Option<&str>,
        confirmation: Confirmation,
        journal: &mut Journal,
    ) -> Result<ProjectApplied, AdminError> {
        let project = resolve_directory(path, label)?;
        let mut projects = load_projects(self.root())?;
        let change = projects.add(project)?;
        if !change.changed {
            return Ok(ProjectApplied {
                change,
                durability: None,
                event_seq: None,
                projects,
            });
        }
        if confirmation.is_missing() {
            return Err(AdminError::ConfirmationRequired {
                operation: "l'aggiunta di un progetto",
            });
        }
        self.commit_projects(projects, change, journal)
    }

    /// Toglie una cartella dai progetti consentiti (N2): l'inverso di
    /// [`Self::add_project`].
    ///
    /// Non richiede conferma: toglie capacità, non la aggiunge. Un
    /// identificativo assente non è un errore e non pubblica alcun evento;
    /// uno fuori formato è un rifiuto. La rimozione applicata pubblica
    /// `projectChanged` con `removed` ed è scritta nel log (D16). A daemon
    /// fermo vale dal prossimo avvio, come per gli adapter; dal residente
    /// (N7) vale subito.
    pub fn remove_project(
        &self,
        project_id: &str,
        journal: &mut Journal,
    ) -> Result<ProjectApplied, AdminError> {
        let mut projects = load_projects(self.root())?;
        let change = projects.remove(project_id)?;
        if !change.changed {
            return Ok(ProjectApplied {
                change,
                durability: None,
                event_seq: None,
                projects,
            });
        }
        self.commit_projects(projects, change, journal)
    }

    /// Scrive l'elenco, pubblica `projectChanged` e lascia la traccia nel
    /// log: come [`Self::commit_registry`] per i progetti.
    fn commit_projects(
        &self,
        projects: Projects,
        change: ProjectChange,
        journal: &mut Journal,
    ) -> Result<ProjectApplied, AdminError> {
        let bytes = projects::serialize(&projects)?;
        let durability = write_document(self.root(), PROJECTS_FILE, &bytes)?;
        let event_seq = publish_project_change(journal, &change)?;
        self.note(Event::AdminChanged(AdminChange::Project(
            change.project_id.clone(),
        )));
        Ok(ProjectApplied {
            change,
            durability: Some(durability),
            event_seq: Some(event_seq),
            projects,
        })
    }

    /// Come [`Self::commit_registry`] e, quando la modifica ha cambiato
    /// qualcosa, la scrive come `admin.changed` (D16) con il soggetto
    /// restituito da `subject`: al log del processo se l'amministrazione ne ha
    /// uno (`with_log`, come fa il residente da AD-071 per i permessi di un
    /// telefono), altrimenti al log della radice. Una richiesta identica non
    /// lascia traccia, come non pubblica eventi.
    fn commit_registry_noted(
        &self,
        registry: Registry,
        change: Change,
        journal: &mut Journal,
        subject: impl FnOnce() -> AdminChange,
    ) -> Result<RegistryApplied, AdminError> {
        let applied = self.commit_registry(registry, change, journal)?;
        if applied.change.changed {
            self.note(Event::AdminChanged(subject()));
        }
        Ok(applied)
    }

    fn commit_registry(
        &self,
        registry: Registry,
        change: Change,
        journal: &mut Journal,
    ) -> Result<RegistryApplied, AdminError> {
        if !change.changed {
            return Ok(RegistryApplied {
                change,
                replaced: None,
                durability: None,
                event_seq: None,
            });
        }
        let bytes = controller_registry::serialize(&registry)?;
        let durability =
            write_document(self.root(), controller_registry::CONTROLLERS_FILE, &bytes)?;
        let event_seq = publish_controller_change(
            journal,
            Some(&change.controller),
            change.kind.as_str(),
            change.grant_revision,
        )?;
        Ok(RegistryApplied {
            change,
            replaced: None,
            durability: Some(durability),
            event_seq: Some(event_seq),
        })
    }

    /// L'inserimento di una voce nata dal pairing (AD-070): una scrittura del
    /// registro, poi gli eventi nell'ordine — prima la revoca della voce
    /// `pending` con la stessa chiave, se c'è, poi l'abbinamento della nuova.
    fn commit_registry_replacing(
        &self,
        registry: Registry,
        paired: controller_registry::Paired,
        journal: &mut Journal,
    ) -> Result<RegistryApplied, AdminError> {
        let bytes = controller_registry::serialize(&registry)?;
        let durability =
            write_document(self.root(), controller_registry::CONTROLLERS_FILE, &bytes)?;
        if let Some(replaced) = &paired.replaced {
            publish_controller_change(
                journal,
                Some(&replaced.controller),
                replaced.kind.as_str(),
                replaced.grant_revision,
            )?;
        }
        let event_seq = publish_controller_change(
            journal,
            Some(&paired.paired.controller),
            paired.paired.kind.as_str(),
            paired.paired.grant_revision,
        )?;
        Ok(RegistryApplied {
            change: paired.paired,
            replaced: paired.replaced,
            durability: Some(durability),
            event_seq: Some(event_seq),
        })
    }

    fn root(&self) -> &VerifiedRoot {
        self.claim.verified_root()
    }
}

/// Registro corrente da una radice verificata, senza occupare slot.
pub fn load_registry(root: &VerifiedRoot) -> Result<Registry, AdminError> {
    let Some(bytes) = read_document(
        root,
        controller_registry::CONTROLLERS_FILE,
        MAX_DOCUMENT_BYTES,
    )?
    else {
        return Ok(Registry::empty());
    };
    match controller_registry::parse(&bytes) {
        controller_registry::Parsed::Initial => Ok(Registry::empty()),
        controller_registry::Parsed::Registered(registry) => Ok(registry),
        controller_registry::Parsed::NonInitialV1 { detail } => Err(AdminError::Unusable {
            file: controller_registry::CONTROLLERS_FILE.to_owned(),
            detail,
        }),
        controller_registry::Parsed::UnsupportedSchema { schema_version } => {
            Err(AdminError::UnsupportedSchema {
                file: controller_registry::CONTROLLERS_FILE.to_owned(),
                schema_version,
            })
        }
        controller_registry::Parsed::Invalid { detail } => {
            Err(AdminError::Registry(RegistryError::Invalid { detail }))
        }
    }
}

/// Porta `controllers.json` alla versione corrente, soltanto in avanti.
///
/// Riscrive il documento soltanto quando conserva una versione precedente
/// ancora leggibile — lo schema 4 di N2, lo schema 3 di D13 P2 o lo schema 2
/// di D10 —; un registro assente o iniziale resta com'è e una versione futura
/// resta un rifiuto alla lettura. Da AD-070 la riscrittura porta a `pending`,
/// con la scadenza contata da `now_ms`, le voci `active` con una chiave e
/// senza primo contatto: le versioni precedenti le scrivevano al commit del
/// pairing, ed è il residuo di una cerimonia che il telefono può non aver
/// concluso — se ha l'esito si attiva al primo contatto, altrimenti sparisce.
/// L'accesso condiviso trattiene il lock della radice e nessun evento di
/// journal viene pubblicato: chi non si è mai presentato non ha mai visto
/// quella voce. `pending` è vero quando qualcosa è cambiato oltre alla versione.
pub fn upgrade_registry(shared: &SharedRoot, now_ms: u64) -> Result<RegistryUpgrade, AdminError> {
    let root = shared.verified_root();
    let unchanged = RegistryUpgrade {
        migrated: false,
        retired: false,
        durability: None,
    };
    let Some(bytes) = read_document(
        root,
        controller_registry::CONTROLLERS_FILE,
        MAX_DOCUMENT_BYTES,
    )?
    else {
        return Ok(unchanged);
    };
    if !matches!(
        controller_registry::stored_version(&bytes),
        Some(
            controller_registry::PREVIOUS_SCHEMA_VERSION
                | controller_registry::CHANNEL_SCHEMA_VERSION
                | controller_registry::D10_SCHEMA_VERSION
        )
    ) {
        return Ok(unchanged);
    }
    let mut registry = load_registry(root)?;
    let pending_expires_at_ms = now_ms.saturating_add(PENDING_TTL_MS);
    let retired = registry.retire_uncontacted(pending_expires_at_ms);
    let bytes = controller_registry::serialize(&registry)?;
    let durability = write_document(root, controller_registry::CONTROLLERS_FILE, &bytes)?;
    Ok(RegistryUpgrade {
        migrated: true,
        retired,
        durability: Some(durability),
    })
}

/// Policy corrente da una radice verificata; assente è conservativa.
pub fn load_policy(root: &VerifiedRoot) -> Result<AdminPolicy, AdminError> {
    match read_document(root, POLICY_FILE, MAX_DOCUMENT_BYTES)? {
        Some(bytes) => policy::parse(&bytes),
        None => Ok(AdminPolicy::conservative()),
    }
}

/// Adapter abilitati da una radice verificata; assente è insieme vuoto.
pub fn load_adapters(root: &VerifiedRoot) -> Result<Adapters, AdminError> {
    match read_document(root, ADAPTERS_FILE, MAX_DOCUMENT_BYTES)? {
        Some(bytes) => adapters::parse(&bytes),
        None => Ok(Adapters::empty()),
    }
}

/// Progetti consentiti da una radice verificata (N2); assente è elenco vuoto.
///
/// È il lettore del residente all'avvio: un documento presente ma
/// inutilizzabile, o di schema futuro, è un errore che nomina il file e non
/// viene mai riparato né interpretato con valori predefiniti. Non occupa
/// alcuno slot e non crea nulla.
pub fn load_projects(root: &VerifiedRoot) -> Result<Projects, AdminError> {
    match read_document(root, PROJECTS_FILE, MAX_PROJECTS_DOCUMENT_BYTES)? {
        Some(bytes) => projects::parse(&bytes),
        None => Ok(Projects::empty()),
    }
}

fn read_document(
    root: &VerifiedRoot,
    name: &str,
    limit: u64,
) -> Result<Option<Vec<u8>>, AdminError> {
    let path = root.path().join(name);
    let file = match root.open_file(OsStr::new(name)) {
        Ok(file) => file,
        Err(PlatformError::FileAbsent { .. }) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut buffer = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut buffer)
        .map_err(|source| AdminError::Io {
            path: path.clone(),
            source,
        })?;
    if u64::try_from(buffer.len()).unwrap_or(u64::MAX) > limit {
        return Err(AdminError::TooLarge { path, limit });
    }
    Ok(Some(buffer))
}

/// Scrive un documento con temporaneo protetto e sostituzione atomica.
fn write_document(root: &VerifiedRoot, name: &str, bytes: &[u8]) -> Result<Durability, AdminError> {
    let pid = std::process::id();
    for attempt in 0..MAX_TEMP_ATTEMPTS {
        let temp = format!("{TEMP_PREFIX}{pid}.{attempt}{TEMP_SUFFIX}");
        let mut file = match root.create_file(OsStr::new(&temp)) {
            Ok(file) => file,
            Err(PlatformError::AlreadyExists { .. }) => continue,
            Err(error) => return Err(error.into()),
        };
        let written = file.write_all(bytes).and_then(|()| {
            platform::sync_file(&file, &root.path().join(&temp))
                .map_err(|error| std::io::Error::other(error.to_string()))
        });
        drop(file);
        if let Err(source) = written {
            let _ = root.remove_file(OsStr::new(&temp));
            return Err(AdminError::Io {
                path: root.path().join(&temp),
                source,
            });
        }
        if let Err(error) = root.replace_file(OsStr::new(&temp), OsStr::new(name)) {
            let _ = root.remove_file(OsStr::new(&temp));
            return Err(error.into());
        }
        let durability = match root.sync_directory()? {
            DirectorySync::Synced => Durability::Synced,
            DirectorySync::Unsupported => Durability::Unknown,
        };
        return Ok(durability);
    }
    Err(AdminError::TemporaryCollision {
        name: name.to_owned(),
    })
}

fn publish_controller_change(
    journal: &mut Journal,
    controller: Option<&str>,
    change: &str,
    grant_revision: u64,
) -> Result<u64, AdminError> {
    let payload = serde_json::to_string(&ControllerChangedEvent {
        schema_version: 1,
        kind: "controllerChanged",
        controller,
        change,
        grant_revision,
    })
    .map_err(|_| AdminError::Policy {
        detail: "evento non codificabile".to_owned(),
    })?;
    publish_event(journal, payload)
}

/// Pubblica `projectChanged` (N2): l'evento porta il solo identificativo del
/// progetto e il tipo di cambiamento, mai il percorso né l'etichetta. La
/// destinazione è il progetto — coperta da `hub` oppure da `project:<id>`,
/// come ogni evento di progetto (AD-031) —, così chi ha il grant su quel
/// progetto apprende che l'elenco è cambiato senza ricevere notizie degli
/// altri.
fn publish_project_change(
    journal: &mut Journal,
    change: &ProjectChange,
) -> Result<u64, AdminError> {
    let payload = serde_json::to_string(&ProjectChangedEvent {
        schema_version: 1,
        kind: "projectChanged",
        project: &change.project_id,
        change: change.kind.as_str(),
    })
    .map_err(|_| AdminError::Projects {
        detail: "evento non codificabile".to_owned(),
    })?;
    let project = ProjectId::new(change.project_id.clone()).map_err(|_| AdminError::Projects {
        detail: format!(
            "identificativo di progetto {:?} non valido per il flusso",
            change.project_id
        ),
    })?;
    let event = StreamEvent {
        event_id: StreamEventId::new(next_event_id()).map_err(AdminError::Stream)?,
        destination: Destination::project(project.clone()),
        project: Some(project),
        payload,
    };
    streaming::publish(journal, &event).map_err(AdminError::Stream)
}

fn publish_event(journal: &mut Journal, payload: String) -> Result<u64, AdminError> {
    let event_id = StreamEventId::new(next_event_id()).map_err(AdminError::Stream)?;
    let event = StreamEvent {
        event_id,
        destination: Destination::hub(),
        project: None,
        payload,
    };
    streaming::publish(journal, &event).map_err(AdminError::Stream)
}

static NEXT_EVENT: AtomicU64 = AtomicU64::new(1);

fn next_event_id() -> String {
    let counter = NEXT_EVENT.fetch_add(1, Ordering::Relaxed);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(counter);
    format!("admin-{counter}-{:016x}", hasher.finish())
}

#[derive(Serialize)]
struct ControllerChangedEvent<'a> {
    #[serde(rename = "schemaVersion")]
    schema_version: u32,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    controller: Option<&'a str>,
    change: &'a str,
    #[serde(rename = "grantRevision")]
    grant_revision: u64,
}

#[derive(Serialize)]
struct AdapterChangedEvent<'a> {
    #[serde(rename = "schemaVersion")]
    schema_version: u32,
    kind: &'static str,
    adapter: &'a str,
    revision: u64,
    /// `removed` soltanto per la rimozione (AD-054): senza, l'evento di una
    /// voce tolta non si distinguerebbe da quello di una voce cambiata. Le
    /// abilitazioni non lo portano, così i loro byte restano quelli di D10.
    #[serde(skip_serializing_if = "Option::is_none")]
    change: Option<&'static str>,
}

#[derive(Serialize)]
struct ProjectChangedEvent<'a> {
    #[serde(rename = "schemaVersion")]
    schema_version: u32,
    kind: &'static str,
    project: &'a str,
    change: &'static str,
}

/// Nome stabile di un'azione concessa a un controller: quello del filo.
pub fn controller_action_name(action: ControllerAction) -> &'static str {
    action.wire_name()
}

/// Legge un'azione concessa dal formato della CLI (`--actions`).
pub fn parse_controller_action(value: &str) -> Option<ControllerAction> {
    match value {
        "startSession" => Some(ControllerAction::StartSession),
        _ => None,
    }
}

/// Le azioni che si possono concedere oggi, coi nomi della CLI: gli stessi che
/// [`parse_controller_action`] legge.
pub fn controller_action_names() -> [&'static str; 1] {
    [ControllerAction::StartSession.wire_name()]
}

#[cfg(test)]
mod tests;
