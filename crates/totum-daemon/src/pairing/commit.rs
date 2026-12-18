//! Commit dell'associazione e recupero dell'esito (D12 P3).
//!
//! Il registro resta in `controllers.json` e il record del pairing in
//! `pairing.json`: due file, quindi due scritture ordinate come prescrive
//! [`docs/d12-pairing.md`](../../../docs/d12-pairing.md).
//!
//! 1. `proposed` → `committing`, con l'esito già calcolato e persistito:
//!    questa scrittura è il punto di non ritorno della conferma locale.
//! 2. inserimento nel registro con [`ControllerGrants::none()`]: questa
//!    scrittura è il punto di commit dell'associazione.
//! 3. `committing` → `confirmed`.
//!
//! Un record `committing` trovato all'apertura viene riconciliato in avanti con
//! lo stesso identificativo: l'inserimento è idempotente, quindi una caduta fra
//! il passo 2 e il passo 3 non duplica né perde l'associazione e non chiede una
//! seconda conferma.
//!
//! L'esito è `{nonce, mac}`: la nonce è scelta dal controller nel payload del
//! canale provvisorio, così il controller può chiedere di nuovo l'esito anche
//! se la risposta si è persa; il MAC è `HMAC-SHA256` con la chiave di recupero
//! derivata dalla cerimonia sui soli valori noti a entrambe le parti — coppia
//! del pairing, nonce e impronta del controller. L'hub non ricalcola il MAC:
//! lo conserva e lo serve a una richiesta che coincide con quella che lo ha
//! prodotto. Una richiesta con nonce o pairing diversi o un record non
//! confermato sono rifiutati prima di qualunque transizione, e il recupero non
//! scrive nulla.

use std::error::Error;
use std::fmt;

use hmac::{Hmac, KeyInit, Mac};
use serde::Serialize;
use sha2::Sha256;

use super::ceremony::{ControllerDescription, Session};
use super::{Durability, Outcome, PairingError, Record, State, hex_lower, save as save_record};
use crate::administration::{AdminError, Administration, RegistryApplied};
use crate::controller_registry::RegistryError;
use crate::journal::Journal;
use crate::platform::{self, PlatformError, VerifiedRoot};

/// Dominio del MAC dell'esito.
pub const RECOVERY_OUTCOME_LABEL: &[u8] = b"totum-e2/v1/recovery/outcome";

/// Calcola l'esito del pairing.
///
/// Il MAC lega il pairing, la nonce scelta dal controller e l'impronta della
/// sua chiave: gli stessi valori che il controller ha in mano. La chiave di
/// recupero deriva dallo scambio, che a sua volta lega le due chiavi di
/// identità, quindi il MAC copre indirettamente il legame stabilito.
pub fn outcome(
    record: &Record,
    session: &Session,
    description: &ControllerDescription,
) -> Result<Outcome, CommitError> {
    let Some(controller) = record.controller() else {
        return Err(CommitError::Mismatch {
            detail: "il record non lega ancora un controller".to_owned(),
        });
    };
    let fingerprint = description.fingerprint();
    if controller.fingerprint != fingerprint {
        return Err(CommitError::Mismatch {
            detail: "la descrizione non corrisponde al controller legato".to_owned(),
        });
    }
    let mut mac =
        <Hmac<Sha256> as KeyInit>::new_from_slice(session.recovery_key()).map_err(|_| {
            CommitError::KeyDerivation {
                detail: "HMAC non inizializzabile con la chiave di recupero".to_owned(),
            }
        })?;
    mac.update(RECOVERY_OUTCOME_LABEL);
    mac.update(record.pairing_id().as_bytes());
    mac.update(hex_lower(&description.recovery_nonce()).as_bytes());
    mac.update(fingerprint.as_bytes());
    let mac = mac.finalize().into_bytes();
    Ok(Outcome {
        nonce: hex_lower(&description.recovery_nonce()),
        mac: hex_lower(&mac),
    })
}

/// Passo 1: calcola l'esito e porta il record a `committing`.
///
/// Il chiamante deve persistere il record appena dopo, prima di scrivere il
/// registro. La scadenza è valutata qui da [`Record::begin_commit`]: se la
/// finestra è scaduta il record passa a `expired` e il commit non avviene.
pub fn prepare(
    record: &mut Record,
    now_ms: u64,
    session: &Session,
    description: &ControllerDescription,
) -> Result<Outcome, CommitError> {
    let outcome = outcome(record, session, description)?;
    record.begin_commit(now_ms, outcome.clone())?;
    Ok(outcome)
}

/// Passo 2: inserisce l'associazione nel registro, in modo idempotente.
///
/// Una voce già presente con lo stesso nome, attiva e con grant `none` è il
/// risultato di un passo 2 già avvenuto: non si riscrive nulla e non si
/// pubblica un secondo evento. Una voce con identificativo uguale ma contenuto
/// diverso non viene toccata: è un conflitto esplicito.
pub fn register(
    administration: &Administration,
    record: &Record,
    journal: &mut Journal,
) -> Result<RegistryApplied, CommitError> {
    if record.state() != State::Committing {
        return Err(CommitError::State {
            state: record.state(),
        });
    }
    let controller = record.controller().ok_or_else(|| CommitError::Mismatch {
        detail: "il record non lega un controller".to_owned(),
    })?;
    Ok(administration.register_paired(
        &controller.id,
        &controller.name,
        controller.public_key.as_deref(),
        journal,
    )?)
}

/// Passo 3: porta il record a `confirmed` e lo persiste.
fn confirm_and_save(record: &mut Record, root: &VerifiedRoot) -> Result<Durability, CommitError> {
    record.confirm()?;
    Ok(save_record(root, record)?)
}

/// Esegue i tre passi sotto il lock già acquisito.
///
/// Se il passo 2 fallisce il record resta `committing`: un tentativo successivo
/// lo riconcilia in avanti. La durabilità riportata è quella peggiore fra le
/// due scritture del record.
pub fn run(
    shared: &platform::SharedRoot,
    record: &mut Record,
    now_ms: u64,
    session: &Session,
    description: &ControllerDescription,
    journal: &mut Journal,
) -> Result<Committed, CommitError> {
    let outcome = prepare(record, now_ms, session, description)?;
    let prepared = save_record(shared.verified_root(), record)?;
    let _exclusive = crate::administration::exclusive();
    let administration = Administration::open(shared)?;
    let applied = register(&administration, record, journal)?;
    let confirmed = confirm_and_save(record, shared.verified_root())?;
    Ok(Committed {
        outcome,
        applied,
        durability: worst(prepared, confirmed),
    })
}

/// Riconcilia in avanti un record `committing` trovato all'apertura.
///
/// Restituisce `None` per ogni altro stato: non inventa associazioni né
/// riapre una finestra. Il registro non viene riscritto se contiene già la
/// voce integra.
pub fn reconcile(
    shared: &platform::SharedRoot,
    record: &mut Record,
    journal: &mut Journal,
) -> Result<Option<Committed>, CommitError> {
    if record.state() != State::Committing {
        return Ok(None);
    }
    let outcome = record
        .outcome()
        .cloned()
        .ok_or_else(|| CommitError::Mismatch {
            detail: "record committing senza esito".to_owned(),
        })?;
    let _exclusive = crate::administration::exclusive();
    let administration = Administration::open(shared)?;
    let applied = register(&administration, record, journal)?;
    let durability = confirm_and_save(record, shared.verified_root())?;
    Ok(Some(Committed {
        outcome,
        applied,
        durability,
    }))
}

/// Richiesta di recupero: coppia del pairing e nonce di quella richiesta.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecoveryRequest<'a> {
    /// Identificativo della cerimonia, esadecimale minuscolo.
    pub pairing_id: &'a str,
    /// Nonce scelta dal controller, esadecimale minuscolo.
    pub nonce: &'a str,
}

/// Esito di un recupero riuscito.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Recovery {
    pairing_id: String,
    nonce: String,
    state: &'static str,
    mac: String,
}

impl Recovery {
    /// Identificativo della cerimonia.
    pub fn pairing_id(&self) -> &str {
        &self.pairing_id
    }

    /// Nonce della richiesta servita.
    pub fn nonce(&self) -> &str {
        &self.nonce
    }

    /// Stato servito; sempre `confirmed`.
    pub fn state(&self) -> &'static str {
        self.state
    }

    /// MAC dell'esito da verificare con la chiave di recupero.
    pub fn mac(&self) -> &str {
        &self.mac
    }
}

/// Recupera l'esito di un pairing confermato, in sola lettura.
///
/// Non acquisisce il lock, non scrive e non cambia stato. Una richiesta per un
/// pairing diverso da quello registrato, o con una nonce diversa da quella
/// legata all'esito, è respinta senza servire nulla.
pub fn recover(
    root: &VerifiedRoot,
    request: RecoveryRequest<'_>,
) -> Result<Recovery, RecoveryError> {
    if !is_hex(request.pairing_id, super::PAIRING_ID_BYTES)
        || !is_hex(request.nonce, super::OUTCOME_NONCE_BYTES)
    {
        return Err(RecoveryError::InvalidRequest);
    }
    let Some(record) = super::load(root)? else {
        return Err(RecoveryError::NotFound);
    };
    if record.state() != State::Confirmed {
        return Err(RecoveryError::NotConfirmed {
            state: record.state(),
        });
    }
    let Some(outcome) = record.outcome() else {
        return Err(RecoveryError::NotConfirmed {
            state: record.state(),
        });
    };
    if record.pairing_id() != request.pairing_id || outcome.nonce != request.nonce {
        return Err(RecoveryError::Mismatch);
    }
    Ok(Recovery {
        pairing_id: record.pairing_id().to_owned(),
        nonce: outcome.nonce.clone(),
        state: "confirmed",
        mac: outcome.mac.clone(),
    })
}

fn worst(left: Durability, right: Durability) -> Durability {
    if left == Durability::Unknown || right == Durability::Unknown {
        Durability::Unknown
    } else {
        right
    }
}

fn is_hex(value: &str, bytes: usize) -> bool {
    value.len() == bytes * 2
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Esito dei tre passi.
#[derive(Clone, Debug)]
pub struct Committed {
    /// Esito servito al controller.
    pub outcome: Outcome,
    /// Voce del registro; `changed` falso se era già presente.
    pub applied: RegistryApplied,
    /// Durabilità peggiore fra le due scritture del record.
    pub durability: Durability,
}

/// Errore del commit.
#[derive(Debug)]
pub enum CommitError {
    /// Transizione o scrittura del record rifiutata.
    Pairing(PairingError),
    /// Registro rifiutato.
    Registry(RegistryError),
    /// Amministrazione non disponibile o scrittura del registro fallita.
    Admin(AdminError),
    /// La descrizione non corrisponde al controller legato.
    Mismatch { detail: String },
    /// Il record non è nello stato che il passo richiede.
    State { state: State },
    /// Derivazione della chiave di recupero fallita.
    KeyDerivation { detail: String },
    /// Radice non più disponibile.
    Platform(PlatformError),
}

impl fmt::Display for CommitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pairing(error) => write!(formatter, "record del pairing: {error}"),
            Self::Registry(error) => write!(formatter, "registro: {error}"),
            Self::Admin(error) => write!(formatter, "amministrazione: {error}"),
            Self::Mismatch { detail } => write!(formatter, "conferma non coerente: {detail}"),
            Self::State { state } => {
                write!(formatter, "stato del pairing non ammesso: {state:?}")
            }
            Self::KeyDerivation { detail } => {
                write!(formatter, "chiave di recupero non derivabile: {detail}")
            }
            Self::Platform(error) => write!(formatter, "radice di stato: {error}"),
        }
    }
}

impl Error for CommitError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Pairing(error) => Some(error),
            Self::Registry(error) => Some(error),
            Self::Admin(error) => Some(error),
            Self::Platform(error) => Some(error),
            _ => None,
        }
    }
}

impl From<PairingError> for CommitError {
    fn from(error: PairingError) -> Self {
        Self::Pairing(error)
    }
}

impl From<RegistryError> for CommitError {
    fn from(error: RegistryError) -> Self {
        Self::Registry(error)
    }
}

impl From<AdminError> for CommitError {
    fn from(error: AdminError) -> Self {
        Self::Admin(error)
    }
}

impl From<PlatformError> for CommitError {
    fn from(error: PlatformError) -> Self {
        Self::Platform(error)
    }
}

/// Errore del recupero.
#[derive(Debug)]
pub enum RecoveryError {
    /// Documento del pairing illeggibile.
    Pairing(PairingError),
    /// Request fuori formato.
    InvalidRequest,
    /// Nessun record del pairing.
    NotFound,
    /// Il record non è `confirmed`.
    NotConfirmed { state: State },
    /// La richiesta non coincide con quella legata all'esito.
    Mismatch,
}

impl fmt::Display for RecoveryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pairing(error) => write!(formatter, "record del pairing: {error}"),
            Self::InvalidRequest => {
                write!(formatter, "richiesta di recupero fuori formato")
            }
            Self::NotFound => write!(formatter, "nessun pairing registrato"),
            Self::NotConfirmed { state } => {
                write!(formatter, "pairing non confermato: {state:?}")
            }
            Self::Mismatch => {
                write!(
                    formatter,
                    "la richiesta non corrisponde all'esito registrato"
                )
            }
        }
    }
}

impl Error for RecoveryError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Pairing(error) => Some(error),
            _ => None,
        }
    }
}

impl From<PairingError> for RecoveryError {
    fn from(error: PairingError) -> Self {
        Self::Pairing(error)
    }
}

impl Recovery {
    /// Documento JSON dell'esito, senza schema: è la risposta del recupero.
    pub fn document(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}
