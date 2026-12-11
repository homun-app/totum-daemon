//! Azzeramento dell'identità dell'hub (D11).
//!
//! `totum identity reset --confirm` revoca ogni associazione dei controller e
//! sostituisce la chiave dell'hub. Non esiste rotazione in banda (ADR-034):
//! l'identità nuova è un'identità diversa, le associazioni precedenti non
//! valgono più e il journal apre una nuova epoca, così un cursore precedente
//! non riprende il flusso.
//!
//! Ordine delle operazioni, scelto perché ogni passo interrotto sia ritentabile:
//!
//! 1. il registro viene sostituito con il contenitore vuoto canonico
//!    (`{"schemaVersion":1,"grantRevision":0,"controllers":[]}`);
//! 2. il journal apre una nuova epoca e svuota eventi, tempi e snapshot: non
//!    viene scritto alcun evento di reset;
//! 3. i log del daemon vengono cancellati per intero;
//! 4. l'archivio delle chiavi viene sostituito con una chiave nuova generata
//!    dalla sorgente di entropia del sistema: è il punto di commit
//!    dell'identità;
//! 5. se `identity.json` era ancora schema 1, viene migrato a schema 2.
//!
//! Un arresto fra due passi lascia uno stato parziale che una seconda
//! esecuzione completa: registro vuoto e nuovo journal non peggiorano la
//! sicurezza, e la chiave precedente resta valida soltanto finché la
//! sostituzione non è avvenuta. Ogni passo usa le primitive verificate della
//! radice e nessun file estraneo viene toccato.
//!
//! L'operazione richiede la conferma esplicita e la radice libera: la CLI
//! acquisisce il lock esclusivo prima di chiamarla, quindi il daemon residente
//! deve essere fermo. Un'identità mai inizializzata (schema 1 senza archivio)
//! non viene considerata azzerabile: non esiste nulla da revocare.

use std::error::Error;
use std::fmt;

use crate::config::Component;
use crate::diagnostics::{self, DiagnosticsError};
use crate::journal::{Journal, JournalError};
use crate::platform::SharedRoot;

use super::{
    ArchiveObservation, CONTROLLERS_FILE, FINGERPRINT_BYTES, IDENTITY_FILE, IdentityError,
    KEY_ARCHIVE_FILE, Observation, archive, document, write,
};

/// Esito dell'azzeramento.
#[derive(Debug)]
pub struct Reset {
    /// Impronta dell'identità precedente, assente se l'archivio mancava già.
    pub previous_fingerprint: Option<[u8; FINGERPRINT_BYTES]>,
    /// Impronta della chiave nuova.
    pub fingerprint: [u8; FINGERPRINT_BYTES],
    /// Epoca del journal dopo l'azzeramento.
    pub epoch: u64,
    /// File di log rimossi, dal più vecchio al più recente.
    pub erased_logs: Vec<String>,
    /// Indica se `identity.json` è stato migrato da schema 1 a schema 2.
    pub identity_migrated: bool,
}

/// Rifiuto o guasto dell'azzeramento.
#[derive(Debug)]
pub enum ResetError {
    /// La conferma esplicita è obbligatoria: nulla è stato toccato.
    ConfirmationRequired,
    /// Identità mai inizializzata (schema 1 senza archivio) o assente.
    NotInitialized,
    /// Lo stato osservato è inutilizzabile o non ammette il reset.
    Identity(IdentityError),
    /// Il journal non è stato aperto o l'epoca non è avanzata.
    Journal(JournalError),
    /// I log non sono stati cancellati.
    Diagnostics(DiagnosticsError),
}

impl fmt::Display for ResetError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResetError::ConfirmationRequired => write!(
                formatter,
                "l'azzeramento revoca ogni associazione: serve la conferma esplicita (--confirm)"
            ),
            ResetError::NotInitialized => write!(
                formatter,
                "identità mai inizializzata: non esiste un'identità da azzerare (avvia il daemon una volta)"
            ),
            ResetError::Identity(error) => write!(formatter, "azzeramento rifiutato: {error}"),
            ResetError::Journal(error) => {
                write!(formatter, "apertura del journal fallita: {error}")
            }
            ResetError::Diagnostics(error) => {
                write!(formatter, "cancellazione dei log fallita: {error}")
            }
        }
    }
}

impl Error for ResetError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            ResetError::Identity(error) => Some(error),
            ResetError::Journal(error) => Some(error),
            ResetError::Diagnostics(error) => Some(error),
            ResetError::ConfirmationRequired | ResetError::NotInitialized => None,
        }
    }
}

/// Azzera l'identità sotto la radice già bloccata.
///
/// Il chiamante deve detenere il lock esclusivo, ottenuto da
/// [`platform::lock`](crate::platform::lock) e condiviso con `share`: mentre il
/// daemon residente vive, la CLI non arriva qui. `confirmed` deve essere
/// `true`; senza conferma l'errore è [`ResetError::ConfirmationRequired`] e
/// nulla è stato letto né scritto.
pub fn reset_identity(shared: &SharedRoot, confirmed: bool) -> Result<Reset, ResetError> {
    if !confirmed {
        return Err(ResetError::ConfirmationRequired);
    }
    let root = shared.verified_root();
    let classification = super::classify(root).map_err(ResetError::Identity)?;
    let identity_was_v1 = matches!(classification.identity, Observation::Initial);

    let previous_fingerprint = match classification.identity {
        Observation::Initialized => match classification.archive {
            ArchiveObservation::Valid { fingerprint } => Some(fingerprint),
            // Un'identità schema 2 senza archivio è riparabile soltanto con
            // una chiave nuova: il reset è il percorso previsto.
            ArchiveObservation::Absent => None,
            ArchiveObservation::Unusable(error) => return Err(ResetError::Identity(error)),
        },
        Observation::Initial => match classification.archive {
            ArchiveObservation::Valid { fingerprint } => Some(fingerprint),
            ArchiveObservation::Absent => return Err(ResetError::NotInitialized),
            ArchiveObservation::Unusable(error) => return Err(ResetError::Identity(error)),
        },
        Observation::Absent => return Err(ResetError::NotInitialized),
        Observation::Registered => unreachable!("identity.json non produce lo stato del registro"),
        Observation::NonInitial { detail } => {
            return Err(ResetError::Identity(IdentityError::NonInitial {
                component: Component::Identity,
                detail,
            }));
        }
        Observation::Unusable(error) => return Err(ResetError::Identity(error)),
    };

    match classification.controllers {
        Observation::NonInitial { detail } => {
            return Err(ResetError::Identity(IdentityError::NonInitial {
                component: Component::Registry,
                detail,
            }));
        }
        Observation::Unusable(error) => return Err(ResetError::Identity(error)),
        Observation::Absent
        | Observation::Initial
        | Observation::Initialized
        | Observation::Registered => {}
    }

    // 1. Registro canonico vuoto.
    let registry = document::serialize_controllers().map_err(ResetError::Identity)?;
    write::replace_atomically(root, CONTROLLERS_FILE, &registry).map_err(ResetError::Identity)?;

    // 2. Nuova epoca del journal, senza eventi.
    let epoch = {
        let (mut journal, _) = Journal::open(shared.clone()).map_err(ResetError::Journal)?;
        journal.reset().map_err(ResetError::Journal)?
    };

    // 3. Log cancellati per intero.
    let erased_logs = diagnostics::erase(root).map_err(ResetError::Diagnostics)?;

    // 4. Chiave nuova: il punto di commit dell'identità.
    let scalar = archive::generate().map_err(ResetError::Identity)?;
    let fingerprint = archive::fingerprint(&scalar);
    let key = archive::serialize(&scalar).map_err(ResetError::Identity)?;
    write::replace_atomically(root, KEY_ARCHIVE_FILE, &key).map_err(ResetError::Identity)?;

    // 5. Migrazione dell'identità schema 1, se ancora presente.
    let identity_migrated = identity_was_v1;
    if identity_migrated {
        let bytes = document::serialize_identity().map_err(ResetError::Identity)?;
        write::replace_atomically(root, IDENTITY_FILE, &bytes).map_err(ResetError::Identity)?;
    }

    Ok(Reset {
        previous_fingerprint,
        fingerprint,
        epoch,
        erased_logs,
        identity_migrated,
    })
}
