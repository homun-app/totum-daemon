//! Persistenza del record di pairing.
//!
//! Il documento è scritto in un temporaneo `.pairing.<pid>.<contatore>.tmp`
//! protetto 0600 dalla radice verificata, sincronizzato e pubblicato con una
//! sostituzione atomica. La pubblicazione riuscita è il punto di commit del
//! record; una durabilità non confermata dalla piattaforma non è un errore e
//! non produce un nuovo tentativo. Un temporaneo rimasto da un arresto non
//! viene rimosso in lettura: la sua pulizia appartiene all'operazione che
//! scrive.

use std::ffi::OsStr;
use std::io::{Read, Write};

use super::{MAX_DOCUMENT_BYTES, PAIRING_FILE, PairingError, Parsed, Record, parse, serialize};
use crate::platform::{self, DirectorySync, PlatformError, VerifiedRoot};

const TEMP_PREFIX: &str = ".pairing.";
const TEMP_SUFFIX: &str = ".tmp";
const MAX_TEMP_ATTEMPTS: u32 = 16;

/// Garanzia di durabilità offerta dalla scrittura del record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Durability {
    /// La voce di directory è stata sincronizzata.
    Synced,
    /// La piattaforma non offre la sincronizzazione della voce.
    Unknown,
}

/// Record corrente dalla radice verificata; assente significa nessun pairing.
pub fn load(root: &VerifiedRoot) -> Result<Option<Record>, PairingError> {
    let path = root.path().join(PAIRING_FILE);
    let file = match root.open_file(OsStr::new(PAIRING_FILE)) {
        Ok(file) => file,
        Err(PlatformError::FileAbsent { .. }) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut buffer = Vec::new();
    file.take(MAX_DOCUMENT_BYTES + 1)
        .read_to_end(&mut buffer)
        .map_err(|source| PairingError::Read {
            path: path.clone(),
            source,
        })?;
    if u64::try_from(buffer.len()).unwrap_or(u64::MAX) > MAX_DOCUMENT_BYTES {
        return Err(PairingError::TooLarge {
            path,
            limit: MAX_DOCUMENT_BYTES,
        });
    }
    match parse(&buffer) {
        Parsed::Record(record) => Ok(Some(*record)),
        Parsed::UnsupportedSchema { schema_version } => {
            Err(PairingError::UnsupportedSchema { schema_version })
        }
        Parsed::Invalid { detail } => Err(PairingError::Invalid { detail }),
    }
}

/// Scrive il record con temporaneo protetto e sostituzione atomica.
pub fn save(root: &VerifiedRoot, record: &Record) -> Result<Durability, PairingError> {
    let bytes = serialize(record)?;
    let pid = std::process::id();
    for attempt in 0..MAX_TEMP_ATTEMPTS {
        let temp = format!("{TEMP_PREFIX}{pid}.{attempt}{TEMP_SUFFIX}");
        let mut file = match root.create_file(OsStr::new(&temp)) {
            Ok(file) => file,
            Err(PlatformError::AlreadyExists { .. }) => continue,
            Err(source) => {
                return Err(PairingError::Write {
                    action: "creazione del temporaneo",
                    source,
                });
            }
        };
        let written = file.write_all(&bytes).and_then(|()| {
            platform::sync_file(&file, &root.path().join(&temp))
                .map_err(|error| std::io::Error::other(error.to_string()))
        });
        drop(file);
        if let Err(source) = written {
            let _ = root.remove_file(OsStr::new(&temp));
            return Err(PairingError::Io {
                path: root.path().join(&temp),
                source,
            });
        }
        if let Err(error) = root.replace_file(OsStr::new(&temp), OsStr::new(PAIRING_FILE)) {
            let _ = root.remove_file(OsStr::new(&temp));
            return Err(PairingError::Write {
                action: "sostituzione del record",
                source: error,
            });
        }
        return match root.sync_directory() {
            Ok(DirectorySync::Synced) => Ok(Durability::Synced),
            Ok(DirectorySync::Unsupported) => Ok(Durability::Unknown),
            Err(source) => Err(PairingError::Write {
                action: "sincronizzazione della directory",
                source,
            }),
        };
    }
    Err(PairingError::TemporaryCollision {
        name: PAIRING_FILE.to_owned(),
    })
}
