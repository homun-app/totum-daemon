//! Canale del controller (D13, passo P1).
//!
//! Il modulo prepara il trasporto del canale: la configurazione esplicita
//! dell'ascolto in `channel.json`, il certificato autofirmato dell'hub
//! persistito in DER e il server TLS 1.3 con autenticazione mutua. In P1 il
//! listener non è collegato al binario residente e non parla ancora la
//! superficie B: le prove usano il server in memoria e socket locali. Il passo
//! P2 aggiunge il riconoscimento per SPKI con il rifiuto `revoked`; il passo
//! P3 aggiunge [`contact`], la prima consegna con [`Prepared`], i documenti
//! `welcome`/`welcomeAck`/`ackOk` e la credenziale del relay persistita prima
//! dell'invio; il passo P4 aggiunge [`surface`], la superficie B di M3 parlata
//! dal controller reale dopo la prima consegna.
//!
//! Regole:
//!
//! - l'ascolto è spento in assenza di `channel.json` e si accende soltanto con
//!   un documento schema 1 valido; schemi futuri, campi sconosciuti o
//!   duplicati, tipi errati e porte fuori intervallo sono rifiuti;
//! - il certificato dell'hub deriva dallo scalare di `keys.json`, viene
//!   generato una sola volta e persistito in DER: la firma ECDSA non è
//!   deterministica, quindi rigenerarlo cambierebbe l'impronta fissata dal
//!   client;
//! - il certificato di un controller non è accettato per la sua catena ma per
//!   lo SPKI, confrontato con la chiave pubblica compressa fissata;
//! - prima dell'autenticazione non esiste alcun byte applicativo.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::diagnostics::events::{self, Event};
use crate::identity::IdentityError;
use crate::platform::{DirectorySync, PlatformError, SharedRoot, VerifiedRoot, sync_file};

pub mod access;
pub mod cert;
pub mod contact;
pub mod server;
pub mod surface;
pub mod tls;

pub use access::{Recognition, recognize};
pub use cert::{HUB_CERT_FILE, HubCertificate};
pub use contact::{Outcome, Prepared};
pub use server::{Limits, Server};
pub use tls::{AnyP256ClientVerifier, PinnedClientVerifier};

/// Nome del documento di configurazione dell'ascolto.
pub const CHANNEL_FILE: &str = "channel.json";
/// Versione dello schema compresa.
pub const CHANNEL_SCHEMA_VERSION: u64 = 1;
/// Porta proposta per l'ascolto.
pub const DEFAULT_PORT: u16 = 7777;
/// Prima porta non privilegiata ammessa.
pub const MIN_PORT: u16 = 1024;
/// Limite di lettura del documento.
pub const MAX_CHANNEL_BYTES: u64 = 64 * 1024;

const TEMP_PREFIX: &str = ".channel.";
const TEMP_SUFFIX: &str = ".tmp";
const MAX_TEMP_ATTEMPTS: u32 = 16;

/// Configurazione persistita dell'ascolto.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Settings {
    enabled: bool,
    port: u16,
}

impl Settings {
    /// Costruisce una configurazione valida.
    ///
    /// Una porta sotto [`MIN_PORT`] è un rifiuto: 0 sceglierebbe una porta
    /// effimera diversa a ogni avvio e le porte privilegiate richiederebbero
    /// l'elevazione che il prodotto non usa.
    pub fn new(enabled: bool, port: u16) -> Result<Self, ChannelError> {
        if port < MIN_PORT {
            return Err(ChannelError::InvalidDocument {
                detail: format!("porta {port} fuori intervallo: minimo {MIN_PORT}"),
            });
        }
        Ok(Self { enabled, port })
    }

    /// Indica se l'ascolto è acceso.
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Porta dell'ascolto.
    pub fn port(&self) -> u16 {
        self.port
    }
}

/// Esito della pubblicazione di `channel.json`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Commit {
    /// Il documento è stato sostituito e la directory sincronizzata.
    Committed,
    /// La sostituzione è avvenuta, ma la voce di directory non è stata
    /// sincronizzata: la durabilità non è confermata.
    CommittedNotDurable { detail: String },
}

impl Commit {
    /// Indica se la durabilità è confermata.
    pub fn durable(&self) -> bool {
        matches!(self, Commit::Committed)
    }
}

#[derive(Deserialize)]
struct Header {
    #[serde(rename = "schemaVersion")]
    schema_version: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    #[serde(rename = "schemaVersion")]
    _schema_version: u64,
    enabled: bool,
    port: u16,
}

#[derive(Serialize)]
struct Outgoing {
    #[serde(rename = "schemaVersion")]
    schema_version: u64,
    enabled: bool,
    port: u16,
}

/// Osserva `channel.json` senza modificare nulla.
///
/// L'assenza del documento significa ascolto spento e non è un errore. Un
/// documento inutilizzabile è un errore: la configurazione non viene né
/// riparata né interpretata con valori predefiniti.
pub fn load(root: &VerifiedRoot) -> Result<Option<Settings>, ChannelError> {
    let Some(bytes) = read_bounded(root, CHANNEL_FILE)? else {
        return Ok(None);
    };
    parse(&bytes).map(Some)
}

/// Come [`load`], su una radice già bloccata.
pub fn load_shared(shared: &SharedRoot) -> Result<Option<Settings>, ChannelError> {
    load(shared.verified_root())
}

/// Sostituisce `channel.json` in modo atomico sotto la radice bloccata.
///
/// Come le altre modifiche dello stato, richiede il lock esclusivo: il
/// chiamante arriva qui soltanto con un [`SharedRoot`] ottenuto da
/// [`platform::lock`](crate::platform::lock), quindi mai mentre il daemon è in
/// esecuzione. La modifica applicata è scritta nel log della radice come
/// `admin.changed` (D16).
pub fn save(shared: &SharedRoot, settings: &Settings) -> Result<Commit, ChannelError> {
    let root = shared.verified_root();
    root.verify_path().map_err(ChannelError::Protection)?;
    let bytes = serialize(settings)?;
    let (temp, mut file) = create_temporary(root)?;
    let path = root.path().join(temp.name());
    file.write_all(&bytes)
        .map_err(|source| ChannelError::Write {
            action: "scrittura del documento",
            source: PlatformError::io(&path, source),
        })?;
    sync_file(&file, &path).map_err(|error| ChannelError::Write {
        action: "sincronizzazione del documento",
        source: error,
    })?;
    drop(file);
    root.replace_file(temp.name(), OsStr::new(CHANNEL_FILE))
        .map_err(|error| ChannelError::Write {
            action: "sostituzione del documento",
            source: error,
        })?;
    temp.keep();
    let commit = sync_directory(root)?;
    events::note_here(shared, &Event::AdminChanged(events::Change::Channel));
    Ok(commit)
}

fn sync_directory(root: &VerifiedRoot) -> Result<Commit, ChannelError> {
    match root.sync_directory() {
        Ok(DirectorySync::Synced) => Ok(Commit::Committed),
        Ok(DirectorySync::Unsupported) => Ok(Commit::CommittedNotDurable {
            detail: "la piattaforma non sincronizza la voce di directory".to_owned(),
        }),
        Err(error) => Ok(Commit::CommittedNotDurable {
            detail: error.to_string(),
        }),
    }
}

fn parse(bytes: &[u8]) -> Result<Settings, ChannelError> {
    if !is_object(bytes) {
        return Err(ChannelError::InvalidDocument {
            detail: "atteso un oggetto JSON in posizione di documento".to_owned(),
        });
    }
    let header: Header =
        serde_json::from_slice(bytes).map_err(|error| ChannelError::InvalidDocument {
            detail: error.to_string(),
        })?;
    if header.schema_version != CHANNEL_SCHEMA_VERSION {
        return Err(ChannelError::UnsupportedSchema {
            schema_version: header.schema_version,
        });
    }
    let document: Document =
        serde_json::from_slice(bytes).map_err(|error| ChannelError::InvalidDocument {
            detail: error.to_string(),
        })?;
    Settings::new(document.enabled, document.port)
}

fn serialize(settings: &Settings) -> Result<Vec<u8>, ChannelError> {
    let document = Outgoing {
        schema_version: CHANNEL_SCHEMA_VERSION,
        enabled: settings.enabled,
        port: settings.port,
    };
    serde_json::to_vec(&document)
        .map(|mut bytes| {
            bytes.push(b'\n');
            bytes
        })
        .map_err(|error| ChannelError::Serialize {
            detail: error.to_string(),
        })
}

fn is_object(bytes: &[u8]) -> bool {
    matches!(
        bytes
            .iter()
            .copied()
            .find(|byte| !matches!(byte, b' ' | b'\t' | b'\n' | b'\r')),
        Some(b'{')
    )
}

/// Legge un file della radice con le primitive verificate, entro il limite.
pub(crate) fn read_bounded(
    root: &VerifiedRoot,
    name: &str,
) -> Result<Option<Vec<u8>>, ChannelError> {
    let path = root.path().join(name);
    let file = match root.open_file(OsStr::new(name)) {
        Ok(file) => file,
        Err(PlatformError::FileAbsent { .. }) => return Ok(None),
        Err(error) => return Err(ChannelError::Protection(error)),
    };
    let mut buffer = Vec::new();
    let mut reader = file.take(MAX_CHANNEL_BYTES + 1);
    reader
        .read_to_end(&mut buffer)
        .map_err(|source| ChannelError::Read { path, source })?;
    if u64::try_from(buffer.len()).unwrap_or(u64::MAX) > MAX_CHANNEL_BYTES {
        return Err(ChannelError::TooLarge {
            path: root.path().join(name),
            limit: MAX_CHANNEL_BYTES,
        });
    }
    Ok(Some(buffer))
}

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

pub(crate) struct PendingFile<'a> {
    root: &'a VerifiedRoot,
    name: OsString,
    remove_on_drop: bool,
}

impl<'a> PendingFile<'a> {
    pub(crate) fn name(&self) -> &OsStr {
        &self.name
    }

    fn keep(mut self) {
        self.remove_on_drop = false;
    }
}

impl Drop for PendingFile<'_> {
    fn drop(&mut self) {
        if self.remove_on_drop {
            let _ = self.root.remove_file(&self.name);
        }
    }
}

/// Crea un temporaneo `.channel.<pid>.<contatore>.tmp` a 0600.
pub(crate) fn create_temporary<'a>(
    root: &'a VerifiedRoot,
) -> Result<(PendingFile<'a>, std::fs::File), ChannelError> {
    for _ in 0..MAX_TEMP_ATTEMPTS {
        let counter = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let name = OsString::from(format!(
            "{TEMP_PREFIX}{}.{counter}{TEMP_SUFFIX}",
            std::process::id()
        ));
        match root.create_file(&name) {
            Ok(file) => {
                return Ok((
                    PendingFile {
                        root,
                        name,
                        remove_on_drop: true,
                    },
                    file,
                ));
            }
            Err(PlatformError::AlreadyExists { .. }) => continue,
            Err(error) => {
                return Err(ChannelError::Write {
                    action: "creazione del temporaneo",
                    source: error,
                });
            }
        }
    }
    Err(ChannelError::TemporaryCollision {
        attempts: MAX_TEMP_ATTEMPTS,
    })
}

/// Errore del canale del controller.
#[derive(Debug)]
pub enum ChannelError {
    /// Lo schema del documento non è compreso.
    UnsupportedSchema { schema_version: u64 },
    /// Il documento o uno dei suoi campi non è valido.
    InvalidDocument { detail: String },
    /// Il file supera il limite di lettura.
    TooLarge { path: PathBuf, limit: u64 },
    /// Lettura fallita dopo l'apertura verificata.
    Read { path: PathBuf, source: io::Error },
    /// La primitiva di piattaforma ha rifiutato collegamento, tipo,
    /// proprietario o protezioni.
    Protection(PlatformError),
    /// Una scrittura, sincronizzazione o pubblicazione è fallita.
    Write {
        action: &'static str,
        source: PlatformError,
    },
    /// La serializzazione del documento è fallita.
    Serialize { detail: String },
    /// I nomi dei file temporanei sono esauriti per collisioni ripetute.
    TemporaryCollision { attempts: u32 },
    /// L'archivio delle chiavi non è utilizzabile.
    Identity(IdentityError),
    /// Il certificato persistito non è un DER valido o non contiene una chiave
    /// P-256.
    InvalidCertificate { detail: String },
    /// Il certificato persistito non corrisponde alla chiave dell'hub.
    CertificateKeyMismatch { path: PathBuf },
    /// La configurazione TLS o l'handshake non sono costruibili.
    Tls { detail: String },
    /// Il listener non è stato aperto.
    Bind { port: u16, source: io::Error },
}

impl fmt::Display for ChannelError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChannelError::UnsupportedSchema { schema_version } => write!(
                formatter,
                "schema della configurazione del canale non compreso: {schema_version}"
            ),
            ChannelError::InvalidDocument { detail } => {
                write!(formatter, "configurazione del canale non valida: {detail}")
            }
            ChannelError::TooLarge { path, limit } => write!(
                formatter,
                "{} supera il limite di {limit} byte",
                path.display()
            ),
            ChannelError::Read { path, source } => {
                write!(formatter, "lettura di {} fallita: {source}", path.display())
            }
            ChannelError::Protection(error) => write!(formatter, "{error}"),
            ChannelError::Write { action, source } => {
                write!(formatter, "{action} fallita: {source}")
            }
            ChannelError::Serialize { detail } => {
                write!(formatter, "serializzazione fallita: {detail}")
            }
            ChannelError::TemporaryCollision { attempts } => write!(
                formatter,
                "nomi temporanei esauriti dopo {attempts} collisioni"
            ),
            ChannelError::Identity(error) => write!(formatter, "identità inutilizzabile: {error}"),
            ChannelError::InvalidCertificate { detail } => {
                write!(formatter, "certificato dell'hub non valido: {detail}")
            }
            ChannelError::CertificateKeyMismatch { path } => write!(
                formatter,
                "{} non corrisponde alla chiave dell'hub: serve un nuovo azzeramento dell'identità",
                path.display()
            ),
            ChannelError::Tls { detail } => write!(formatter, "trasporto TLS: {detail}"),
            ChannelError::Bind { port, source } => {
                write!(formatter, "ascolto sulla porta {port} non aperto: {source}")
            }
        }
    }
}

impl std::error::Error for ChannelError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ChannelError::Protection(error) => Some(error),
            ChannelError::Write { source, .. } => Some(source),
            ChannelError::Identity(error) => Some(error),
            ChannelError::Read { source, .. } => Some(source),
            ChannelError::Bind { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl From<PlatformError> for ChannelError {
    fn from(error: PlatformError) -> Self {
        ChannelError::Protection(error)
    }
}

impl From<IdentityError> for ChannelError {
    fn from(error: IdentityError) -> Self {
        ChannelError::Identity(error)
    }
}

#[cfg(test)]
mod tests;
