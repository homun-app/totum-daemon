//! Diagnostica D10: log strutturati redatti con i limiti di AD-021.
//!
//! Il modulo realizza soltanto la parte dei log della decisione Q23 come
//! libreria testabile: file locali per account nella radice già verificata,
//! protezione 0600, nessun invio in rete e nessuna telemetria. Un record non
//! ha alcun campo di contenuto: porta un livello, un codice stabile e al più
//! cinque identificativi opachi (sessione, richiesta, controller, adapter,
//! progetto). Prompt, transcript, percorsi, token e impronte non hanno un
//! posto dove essere scritti, e un documento che li contenesse viene scartato
//! in lettura.
//!
//! - `daemon.log` è il file corrente; `daemon.log.1` … `daemon.log.7` sono le
//!   generazioni ruotate, dalla più recente alla più vecchia;
//! - la rotazione avviene quando un record porterebbe il corrente oltre 1 MiB;
//!   insieme fanno al massimo otto file, quindi 8 MiB per account;
//! - un file il cui record più recente ha più di 14 giorni viene rimosso;
//!   oltre i limiti si cancella sempre dal più vecchio;
//! - la retention è applicata all'apertura e a ogni rotazione;
//! - la lettura scarta righe parziali, documenti di schema futuro e documenti
//!   estranei, senza inventare record; l'esportazione restituisce gli stessi
//!   record redatti e avviene soltanto su richiesta esplicita del chiamante.
//!
//! I log non promettono durabilità: non c'è una sincronizzazione per record e
//! una caduta può lasciare l'ultima riga incompleta. Il modulo non cancella
//! nulla da `totum doctor` e non tocca il journal: la cancellazione legata
//! all'identità è di D11. Dal D16 (AD-058) il binario residente scrive i
//! propri eventi attraverso [`events`], che possiede l'oggetto in un thread
//! dedicato, e la lettura è possibile mentre il daemon scrive: una lettura
//! concorrente non vede mai una riga parziale e tollera una rotazione in
//! corso.

use std::cmp::Reverse;
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::fmt;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer, Serialize};

use crate::platform::{Consumer, PlatformError, RootClaim, SharedRoot, VerifiedRoot};

pub mod events;

/// Nome del file di log corrente.
pub const CURRENT_FILE: &str = "daemon.log";

/// Prefisso delle generazioni ruotate.
pub const ROTATED_PREFIX: &str = "daemon.log.";

/// Dimensione massima di un singolo file prima della rotazione.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Tetto complessivo per account, corrente compreso.
pub const MAX_TOTAL_BYTES: u64 = 8 * MAX_FILE_BYTES;

/// Numero massimo di file, corrente compreso.
pub const MAX_FILES: usize = 8;

/// Età massima di un file, misurata dal suo record più recente.
pub const MAX_AGE: Duration = Duration::from_secs(14 * 24 * 60 * 60);

const MAX_ROTATED: u8 = 7;
const MAX_RECORD_BYTES: usize = 1024;
const MAX_CODE_CHARS: usize = 64;
const MAX_ID_CHARS: usize = 128;
const SCHEMA_VERSION: u32 = 1;
const MAX_AGE_MS: u64 = 14 * 24 * 60 * 60 * 1000;
/// Limite di sicurezza per la lettura di un singolo file, anche se corrotto.
const MAX_READ_BYTES: u64 = MAX_TOTAL_BYTES;

/// Livello del record, senza testo libero. L'ordine di dichiarazione va dal
/// più severo al meno severo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
}

impl Level {
    /// Vero se il livello è severo almeno quanto `minimum`: `error` supera
    /// ogni minimo, `info` non supera `warn`.
    pub fn at_least(self, minimum: Self) -> bool {
        self <= minimum
    }
}

/// Codice stabile dell'evento, minuscolo e senza spazi.
///
/// Il primo carattere è una lettera; seguono lettere minuscole, cifre e i
/// separatori `.`, `-`, `_`. Un codice non è un messaggio: descrive la classe
/// dell'evento, non il suo contenuto.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct LogCode(String);

impl LogCode {
    pub fn new(value: impl Into<String>) -> Result<Self, DiagnosticsError> {
        let value = value.into();
        let mut bytes = value.bytes();
        let first = bytes.next().ok_or(DiagnosticsError::InvalidCode)?;
        if !first.is_ascii_lowercase() || value.len() > MAX_CODE_CHARS {
            return Err(DiagnosticsError::InvalidCode);
        }
        if !bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-' | b'_')
        }) {
            return Err(DiagnosticsError::InvalidCode);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for LogCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for LogCode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

/// Identificativo opaco ammesso in un record.
///
/// È assegnato dall'hub e non interpretato; il formato ammesso è lo stesso
/// degli identificativi dei flussi di D9.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Id(String);

impl Id {
    pub fn new(value: impl Into<String>) -> Result<Self, DiagnosticsError> {
        let value = value.into();
        if value.is_empty() || value.len() > MAX_ID_CHARS {
            return Err(DiagnosticsError::InvalidId);
        }
        if !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b':'))
        {
            return Err(DiagnosticsError::InvalidId);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Id {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

/// Record da scrivere: livello, codice e identificativi opachi.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    level: Level,
    code: LogCode,
    session: Option<Id>,
    request: Option<Id>,
    controller: Option<Id>,
    adapter: Option<Id>,
    project: Option<Id>,
}

impl Record {
    pub fn new(level: Level, code: LogCode) -> Self {
        Self {
            level,
            code,
            session: None,
            request: None,
            controller: None,
            adapter: None,
            project: None,
        }
    }

    pub fn level(&self) -> Level {
        self.level
    }

    pub fn code(&self) -> &LogCode {
        &self.code
    }

    pub fn session(&self) -> Option<&Id> {
        self.session.as_ref()
    }

    pub fn request(&self) -> Option<&Id> {
        self.request.as_ref()
    }

    pub fn controller(&self) -> Option<&Id> {
        self.controller.as_ref()
    }

    pub fn adapter(&self) -> Option<&Id> {
        self.adapter.as_ref()
    }

    pub fn project(&self) -> Option<&Id> {
        self.project.as_ref()
    }

    #[must_use]
    pub fn with_session(mut self, id: Id) -> Self {
        self.session = Some(id);
        self
    }

    #[must_use]
    pub fn with_request(mut self, id: Id) -> Self {
        self.request = Some(id);
        self
    }

    #[must_use]
    pub fn with_controller(mut self, id: Id) -> Self {
        self.controller = Some(id);
        self
    }

    #[must_use]
    pub fn with_adapter(mut self, id: Id) -> Self {
        self.adapter = Some(id);
        self
    }

    #[must_use]
    pub fn with_project(mut self, id: Id) -> Self {
        self.project = Some(id);
        self
    }
}

/// Record letto, con il tempo di ingestione assegnato dall'hub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredRecord {
    timestamp_ms: u64,
    record: Record,
}

impl StoredRecord {
    /// Millisecondi dall'epoch Unix, dal clock dell'hub.
    pub fn timestamp_ms(&self) -> u64 {
        self.timestamp_ms
    }

    pub fn record(&self) -> &Record {
        &self.record
    }

    /// Documento JSON redatto dello stesso formato scritto su disco.
    pub fn to_document(&self) -> Result<String, DiagnosticsError> {
        serde_json::to_string(&WireRecord::encode(&self.record, self.timestamp_ms))
            .map_err(DiagnosticsError::Encode)
    }
}

/// Statistiche dei soli log conservati.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogStats {
    pub files: usize,
    pub total_bytes: u64,
    pub oldest_timestamp_ms: Option<u64>,
    pub newest_timestamp_ms: Option<u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireRecord {
    schema_version: u32,
    timestamp_ms: u64,
    level: Level,
    code: LogCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    controller: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adapter: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<Id>,
}

impl WireRecord {
    fn encode(record: &Record, timestamp_ms: u64) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            timestamp_ms,
            level: record.level,
            code: record.code.clone(),
            session: record.session.clone(),
            request: record.request.clone(),
            controller: record.controller.clone(),
            adapter: record.adapter.clone(),
            project: record.project.clone(),
        }
    }

    fn into_stored(self) -> StoredRecord {
        StoredRecord {
            timestamp_ms: self.timestamp_ms,
            record: Record {
                level: self.level,
                code: self.code,
                session: self.session,
                request: self.request,
                controller: self.controller,
                adapter: self.adapter,
                project: self.project,
            },
        }
    }
}

/// Errori del modulo di diagnostica.
#[derive(Debug)]
pub enum DiagnosticsError {
    Platform(PlatformError),
    Io(std::io::Error),
    /// Un'altra istanza di diagnostica è già aperta sulla stessa radice.
    AlreadyOpen {
        path: PathBuf,
    },
    /// Codice non conforme: vuoto, troppo lungo o con caratteri non ammessi.
    InvalidCode,
    /// Identificativo non conforme: vuoto, troppo lungo o con caratteri non
    /// ammessi.
    InvalidId,
    /// Il record codificato supera il limite interno.
    RecordTooLarge,
    Encode(serde_json::Error),
}

impl fmt::Display for DiagnosticsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DiagnosticsError::Platform(error) => write!(formatter, "{error}"),
            DiagnosticsError::Io(error) => write!(formatter, "errore dei log: {error}"),
            DiagnosticsError::AlreadyOpen { path } => write!(
                formatter,
                "diagnostica già aperta su questa radice ({}): una seconda istanza non è ammessa",
                path.display()
            ),
            DiagnosticsError::InvalidCode => write!(
                formatter,
                "codice del log non valido: ammessi minuscole, cifre, '.', '-' e '_', fino a {MAX_CODE_CHARS} caratteri"
            ),
            DiagnosticsError::InvalidId => write!(
                formatter,
                "identificativo del log non valido: ammessi alfanumerici, '.', '-', '_' e ':', fino a {MAX_ID_CHARS} caratteri"
            ),
            DiagnosticsError::RecordTooLarge => write!(
                formatter,
                "record del log oltre {MAX_RECORD_BYTES} byte: non viene scritto"
            ),
            DiagnosticsError::Encode(error) => {
                write!(formatter, "codifica del record del log fallita: {error}")
            }
        }
    }
}

impl std::error::Error for DiagnosticsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            DiagnosticsError::Platform(error) => Some(error),
            DiagnosticsError::Io(error) => Some(error),
            DiagnosticsError::Encode(error) => Some(error),
            _ => None,
        }
    }
}

impl From<PlatformError> for DiagnosticsError {
    fn from(error: PlatformError) -> Self {
        Self::Platform(error)
    }
}

impl From<std::io::Error> for DiagnosticsError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// Log strutturati redatti di un account.
///
/// Si ottiene soltanto da [`Diagnostics::open`] con una radice condivisa e
/// bloccata; trattiene l'occupazione del componente per tutta la vita
/// dell'oggetto, quindi una seconda istanza sulla stessa radice è rifiutata
/// prima di toccare i file.
#[derive(Debug)]
pub struct Diagnostics {
    claim: RootClaim,
}

impl Diagnostics {
    /// Apre i log della radice, applica la retention e prepara il corrente.
    ///
    /// All'apertura un file corrente oltre 1 MiB viene ruotato, i file il cui
    /// record più recente ha più di 14 giorni vengono rimossi e si cancellano
    /// file dal più vecchio finché il totale resta entro 8 MiB e otto file.
    /// Un oggetto estraneo con un nome riservato non viene mai cancellato:
    /// l'apertura fallisce con l'errore di piattaforma corrispondente.
    pub fn open(root: SharedRoot, now: SystemTime) -> Result<Self, DiagnosticsError> {
        let path = root.path().to_path_buf();
        let claim = root
            .claim(Consumer::Diagnostics)
            .ok_or(DiagnosticsError::AlreadyOpen { path })?;
        let diagnostics = Self { claim };
        if diagnostics.current_size_if_present()? > MAX_FILE_BYTES {
            diagnostics.rotate()?;
        }
        diagnostics.enforce_retention(now)?;
        diagnostics.open_current()?;
        Ok(diagnostics)
    }

    /// Radice ancorata su cui vivono i log.
    pub fn path(&self) -> &Path {
        self.claim.verified_root().path()
    }

    /// Scrive un record, ruotando il corrente se il record lo porterebbe oltre
    /// 1 MiB. Il tempo è quello dell'hub, fornito dal chiamante.
    pub fn write(&mut self, now: SystemTime, record: &Record) -> Result<(), DiagnosticsError> {
        let mut bytes = serde_json::to_vec(&WireRecord::encode(record, timestamp_ms(now)))
            .map_err(DiagnosticsError::Encode)?;
        bytes.push(b'\n');
        if bytes.len() > MAX_RECORD_BYTES {
            return Err(DiagnosticsError::RecordTooLarge);
        }

        let mut file = self.open_current()?;
        let len = file.metadata()?.len();
        if len > 0 && len + bytes.len() as u64 > MAX_FILE_BYTES {
            drop(file);
            self.rotate()?;
            self.enforce_retention(now)?;
            file = self.open_current()?;
        }
        file.seek(SeekFrom::End(0))?;
        file.write_all(&bytes)?;
        Ok(())
    }

    /// Gli ultimi `limit` record conservati, dal più vecchio al più recente.
    ///
    /// Una riga parziale, un documento estraneo o un documento di schema
    /// futuro vengono scartati; un file illeggibile o con protezioni errate
    /// produce un errore. Non occupa l'oggetto: è la stessa lettura di
    /// [`read_retained`] sulla radice dell'istanza.
    pub fn read(&self, limit: usize) -> Result<Vec<StoredRecord>, DiagnosticsError> {
        read_retained(self.root(), limit)
    }

    /// L'ultimo record conservato che supera `keep`, cercato dal più recente
    /// e fermatosi al primo: i file più vecchi non si leggono se non serve.
    /// `None` quando nessun record conservato lo supera.
    pub(crate) fn last_retained(
        &self,
        keep: impl Fn(&Record) -> bool,
    ) -> Result<Option<StoredRecord>, DiagnosticsError> {
        for name in log_file_names(self.root())?.into_iter().rev() {
            let records = read_file(self.root(), &name)?;
            if let Some(last) = records
                .into_iter()
                .rev()
                .find(|stored| keep(stored.record()))
            {
                return Ok(Some(last));
            }
        }
        Ok(None)
    }

    /// Tutti i record conservati, dal più vecchio al più recente.
    ///
    /// È la sorgente di un'esportazione esplicita: il chiamante decide se e
    /// dove scriverli, con la stessa redazione della scrittura.
    pub fn export(&self) -> Result<Vec<StoredRecord>, DiagnosticsError> {
        collect(self.root())
    }

    /// Stato dei soli log conservati: file, byte e intervallo temporale.
    pub fn stats(&self) -> Result<LogStats, DiagnosticsError> {
        stats_of(self.root())
    }

    fn root(&self) -> &VerifiedRoot {
        self.claim.verified_root()
    }

    /// Apre il corrente per la scrittura, creandolo soltanto se manca.
    fn open_current(&self) -> Result<File, DiagnosticsError> {
        match self
            .root()
            .open_existing_state_file(OsStr::new(CURRENT_FILE), true)
        {
            Ok(file) => Ok(file),
            Err(PlatformError::FileAbsent { .. }) => {
                match self.root().create_read_write_file(OsStr::new(CURRENT_FILE)) {
                    Ok(file) => Ok(file),
                    Err(PlatformError::AlreadyExists { .. }) => self
                        .root()
                        .open_existing_state_file(OsStr::new(CURRENT_FILE), true)
                        .map_err(Into::into),
                    Err(error) => Err(error.into()),
                }
            }
            Err(error) => Err(error.into()),
        }
    }

    fn current_size_if_present(&self) -> Result<u64, DiagnosticsError> {
        match self
            .root()
            .open_existing_state_file(OsStr::new(CURRENT_FILE), true)
        {
            Ok(file) => Ok(file.metadata()?.len()),
            Err(PlatformError::FileAbsent { .. }) => Ok(0),
            Err(error) => Err(error.into()),
        }
    }

    /// Ruota il corrente: `.7` viene rimosso, le generazioni slittano di uno e
    /// il corrente diventa `.1`; il nuovo corrente nasce vuoto.
    fn rotate(&self) -> Result<(), DiagnosticsError> {
        self.remove_if_present(&rotated_name(MAX_ROTATED))?;
        for index in (1..MAX_ROTATED).rev() {
            self.rename_if_present(&rotated_name(index), &rotated_name(index + 1))?;
        }
        self.rename_if_present(CURRENT_FILE, &rotated_name(1))?;
        // Il file resta chiuso: nessun altro accesso alla radice viene bloccato.
        self.root()
            .create_read_write_file(OsStr::new(CURRENT_FILE))?;
        Ok(())
    }

    /// Applica età e tetti; cancella sempre dal più vecchio.
    fn enforce_retention(&self, now: SystemTime) -> Result<(), DiagnosticsError> {
        let now_ms = timestamp_ms(now);
        for name in log_file_names(self.root())? {
            let size = file_len(self.root(), &name)?;
            if size == 0 {
                if name != CURRENT_FILE {
                    self.remove_if_present(&name)?;
                }
                continue;
            }
            let Some(last) = last_timestamp(self.root(), &name)? else {
                continue;
            };
            if last.saturating_add(MAX_AGE_MS) < now_ms {
                self.remove_if_present(&name)?;
            }
        }

        loop {
            let names = log_file_names(self.root())?;
            let mut total_bytes = 0;
            for name in &names {
                total_bytes += file_len(self.root(), name)?;
            }
            if names.len() <= MAX_FILES && total_bytes <= MAX_TOTAL_BYTES {
                break;
            }
            let Some(oldest) = names.first() else {
                break;
            };
            self.remove_if_present(oldest)?;
        }
        Ok(())
    }

    fn remove_if_present(&self, name: &str) -> Result<(), DiagnosticsError> {
        match self.root().remove_file(OsStr::new(name)) {
            Ok(()) | Err(PlatformError::FileAbsent { .. }) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn rename_if_present(&self, from: &str, to: &str) -> Result<(), DiagnosticsError> {
        match self.root().replace_file(OsStr::new(from), OsStr::new(to)) {
            Ok(()) | Err(PlatformError::FileAbsent { .. }) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

/// Ispezione in sola lettura dei log conservati.
///
/// Non occupa lo slot del componente, non ruota, non applica retention e non
/// crea file: è la sorgente di `totum doctor` quando il daemon può essere in
/// esecuzione. Un file illeggibile o con protezioni errate produce un errore.
pub fn inspect(root: &VerifiedRoot) -> Result<LogStats, DiagnosticsError> {
    stats_of(root)
}

/// Gli ultimi `limit` record conservati in una radice verificata, dal più
/// vecchio al più recente, senza occupare lo slot del componente.
///
/// È la lettura di chi non possiede l'oggetto — il canale amministrativo
/// mentre il daemon scrive — e vale per la stessa radice dell'istanza che
/// scrive: scarta righe parziali, documenti estranei e documenti di schema
/// futuro, mentre un file illeggibile o con protezioni errate produce un
/// errore. Con `limit` zero non restituisce nulla.
pub fn read_retained(
    root: &VerifiedRoot,
    limit: usize,
) -> Result<Vec<StoredRecord>, DiagnosticsError> {
    read_filtered(root, limit, |_| true).map(|(records, _)| records)
}

/// Come [`read_retained`], soltanto fra i record che superano `keep`, e con
/// quanti fra quelli non rientrano nel limite: è la coda filtrata di D16, con
/// il filtro applicato prima del limite.
pub(crate) fn read_filtered(
    root: &VerifiedRoot,
    limit: usize,
    keep: impl Fn(&Record) -> bool,
) -> Result<(Vec<StoredRecord>, usize), DiagnosticsError> {
    let mut tail: VecDeque<StoredRecord> = VecDeque::new();
    let mut dropped = 0usize;
    for name in log_file_names(root)? {
        for stored in read_file(root, &name)? {
            if !keep(stored.record()) {
                continue;
            }
            if limit == 0 {
                dropped += 1;
                continue;
            }
            if tail.len() == limit {
                tail.pop_front();
                dropped += 1;
            }
            tail.push_back(stored);
        }
    }
    Ok((tail.into_iter().collect(), dropped))
}

fn stats_of(root: &VerifiedRoot) -> Result<LogStats, DiagnosticsError> {
    let names = log_file_names(root)?;
    let mut total_bytes = 0;
    let mut oldest_timestamp_ms: Option<u64> = None;
    let mut newest_timestamp_ms: Option<u64> = None;
    for name in &names {
        total_bytes += file_len(root, name)?;
        for record in read_file(root, name)? {
            oldest_timestamp_ms = Some(
                oldest_timestamp_ms
                    .map_or(record.timestamp_ms, |value| value.min(record.timestamp_ms)),
            );
            newest_timestamp_ms = Some(
                newest_timestamp_ms
                    .map_or(record.timestamp_ms, |value| value.max(record.timestamp_ms)),
            );
        }
    }
    Ok(LogStats {
        files: names.len(),
        total_bytes,
        oldest_timestamp_ms,
        newest_timestamp_ms,
    })
}

fn file_len(root: &VerifiedRoot, name: &str) -> Result<u64, DiagnosticsError> {
    match root.open_file(OsStr::new(name)) {
        Ok(file) => Ok(file.metadata()?.len()),
        // Fra l'elenco dei nomi e l'apertura una rotazione può aver rinominato
        // il file, o una rimozione manuale lo ha tolto: non è illeggibile.
        Err(PlatformError::FileAbsent { .. }) => Ok(0),
        Err(error) => Err(error.into()),
    }
}

fn last_timestamp(root: &VerifiedRoot, name: &str) -> Result<Option<u64>, DiagnosticsError> {
    Ok(read_file(root, name)?
        .last()
        .map(|record| record.timestamp_ms))
}

/// Rimuove tutti i file di log della radice, senza toccare altro.
///
/// Cancella soltanto i nomi riconosciuti da [`log_file_names`] — `daemon.log`
/// e le generazioni ruotate — in sola scrittura, con le primitive verificate
/// della radice. Un nome assente fra la classificazione e la rimozione non è un
/// errore. È usata dall'azzeramento dell'identità (D11): un'identità nuova non
/// conserva i log della precedente.
pub fn erase(root: &VerifiedRoot) -> Result<Vec<String>, DiagnosticsError> {
    let mut removed = Vec::new();
    for name in log_file_names(root)? {
        match root.remove_file(OsStr::new(&name)) {
            Ok(()) => removed.push(name),
            Err(PlatformError::FileAbsent { .. }) => {}
            Err(error) => return Err(DiagnosticsError::Platform(error)),
        }
    }
    Ok(removed)
}

fn collect(root: &VerifiedRoot) -> Result<Vec<StoredRecord>, DiagnosticsError> {
    let mut records = Vec::new();
    for name in log_file_names(root)? {
        records.extend(read_file(root, &name)?);
    }
    Ok(records)
}

fn read_file(root: &VerifiedRoot, name: &str) -> Result<Vec<StoredRecord>, DiagnosticsError> {
    let file = match root.open_file(OsStr::new(name)) {
        Ok(file) => file,
        // Fra l'elenco dei nomi e l'apertura una rotazione può aver rinominato
        // il file, o una rimozione manuale lo ha tolto: non è illeggibile e
        // non contiene più record da leggere.
        Err(PlatformError::FileAbsent { .. }) => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut data = Vec::new();
    file.take(MAX_READ_BYTES).read_to_end(&mut data)?;
    let mut records = Vec::new();
    for line in data.split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        let Ok(wire) = serde_json::from_slice::<WireRecord>(line) else {
            continue;
        };
        if wire.schema_version != SCHEMA_VERSION {
            continue;
        }
        records.push(wire.into_stored());
    }
    Ok(records)
}

/// Nomi dei soli file di log, dal più vecchio al più recente.
fn log_file_names(root: &VerifiedRoot) -> Result<Vec<String>, DiagnosticsError> {
    let mut names: Vec<(u8, String)> = Vec::new();
    for name in root.list_file_names()? {
        let Some(text) = name.to_str() else {
            continue;
        };
        if text == CURRENT_FILE {
            names.push((0, CURRENT_FILE.to_owned()));
        } else if let Some(suffix) = text.strip_prefix(ROTATED_PREFIX)
            && let Ok(index) = suffix.parse::<u8>()
            && (1..=MAX_ROTATED).contains(&index)
        {
            names.push((index, text.to_owned()));
        }
    }
    names.sort_by_key(|(index, _)| Reverse(*index));
    Ok(names.into_iter().map(|(_, name)| name).collect())
}

fn rotated_name(index: u8) -> String {
    format!("{ROTATED_PREFIX}{index}")
}

fn timestamp_ms(now: SystemTime) -> u64 {
    now.duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_lowercase_tokens() {
        assert!(LogCode::new("daemon.ready").is_ok());
        assert!(LogCode::new("lock_acquired-1").is_ok());
        assert!(LogCode::new("Daemon.ready").is_err());
        assert!(LogCode::new("").is_err());
        assert!(LogCode::new("daemon ready").is_err());
        assert!(LogCode::new("1daemon").is_err());
        assert!(LogCode::new("a".repeat(MAX_CODE_CHARS + 1)).is_err());
    }

    #[test]
    fn ids_are_opaque_and_bounded() {
        assert!(Id::new("sess-1.abc").is_ok());
        assert!(Id::new("has space").is_err());
        assert!(Id::new("quote\"inside").is_err());
        assert!(Id::new("").is_err());
        assert!(Id::new("x".repeat(MAX_ID_CHARS + 1)).is_err());
    }

    #[test]
    fn wire_records_reject_content_fields() {
        let forged = br#"{"schemaVersion":1,"timestampMs":1,"level":"info","code":"daemon.ready","prompt":"sk-live-SECRET"}"#;
        assert!(serde_json::from_slice::<WireRecord>(forged).is_err());

        let valid = br#"{"schemaVersion":1,"timestampMs":1,"level":"info","code":"daemon.ready","session":"sess-1"}"#;
        let wire = serde_json::from_slice::<WireRecord>(valid).expect("record valido");
        assert_eq!(wire.schema_version, SCHEMA_VERSION);
        assert_eq!(
            wire.into_stored().record().session().unwrap().as_str(),
            "sess-1"
        );
    }

    #[test]
    fn timestamps_before_the_epoch_are_zero() {
        let before = UNIX_EPOCH - Duration::from_secs(10);
        assert_eq!(timestamp_ms(before), 0);
        assert_eq!(timestamp_ms(UNIX_EPOCH + Duration::from_millis(42)), 42);
    }
}
