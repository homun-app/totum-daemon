//! Flussi dei controller D9: snapshot, cursore opaco, ripresa e heartbeat.
//!
//! Il modulo realizza AD-020. La posizione nel journal e l'epoch restano
//! interne: il controller riceve un token opaco, specifico del proprio
//! identificativo, che lega una posizione alla revisione dei grant in cui è
//! nato. La visibilità è decisa alla consegna, con i grant correnti, e il
//! cursore avanza soltanto quando un evento visibile è stato consegnato; un
//! evento invisibile non produce messaggi e non muove il token, così dai
//! numeri ricevuti non si ricava il volume dell'attività altrui.
//!
//! - `snapshot` è coerente a una posizione del journal e consegna gli eventi
//!   visibili fino a quella posizione con il cursore della posizione stessa;
//! - `poll` consegna gli eventi visibili successivi in ordine di journal, con
//!   un numero di consegna che cresce di uno in uno sulla connessione;
//! - `heartbeat` ripete l'ultimo cursore consegnato e dichiara se esistono
//!   eventi visibili oltre, senza emettere token nuovi;
//! - `resume` verifica token, epoch, revisione dei grant e retention, oppure
//!   risponde `resyncRequired` con il motivo; non inventa mai eventi;
//! - `set_controller_grants` incrementa la revisione, chiude gli stream del
//!   controller con `grantsChanged` e svuota le sottoscrizioni.
//!
//! Il token non è firmato: la tabella dei cursori vive nel processo e un
//! cursore precedente a un riavvio dell'hub è `invalidCursor`. La protezione
//! d'integrità arriva con D11. Il modulo non apre canali e non è collegato al
//! binario residente.

use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::hash::{BuildHasher, Hasher};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer, Serialize};

use totum_contract::ids::{ProjectId, SessionId};

use crate::journal::{Journal, JournalError, Position};

/// Dominio del documento nel journal condiviso.
pub const DOMAIN: &str = "stream";

/// Stesso limite dei record del journal.
pub const MAX_EVENT_BYTES: usize = 64 * 1024;

/// Versione del documento del flusso.
const SCHEMA_VERSION: u32 = 1;
const MAX_ID_CHARS: usize = 128;
const PAGE_SIZE: usize = 16;
const MAX_SNAPSHOT_EVENTS: usize = 4096;
const RESUME_BATCH: usize = 64;

/// Identificativo di un evento del flusso. Opaco per il contratto: serve alla
/// deduplica della proiezione del client, non all'ordinamento.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct StreamEventId(String);

impl StreamEventId {
    pub fn new(value: impl Into<String>) -> Result<Self, StreamError> {
        let value = value.into();
        if value.is_empty() || value.len() > MAX_ID_CHARS {
            return Err(StreamError::InvalidEvent);
        }
        if !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b':'))
        {
            return Err(StreamError::InvalidEvent);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for StreamEventId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for StreamEventId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

/// Destinazione di un evento: il solo criterio di visibilità. Un controller
/// vede esattamente le destinazioni elencate nei propri grant, senza
/// implicazioni gerarchiche.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "camelCase")]
pub enum Destination {
    Hub,
    Project(ProjectId),
    Session(SessionId),
}

impl Destination {
    pub fn hub() -> Self {
        Self::Hub
    }

    pub fn project(id: ProjectId) -> Self {
        Self::Project(id)
    }

    pub fn session(id: SessionId) -> Self {
        Self::Session(id)
    }
}

/// Evento del flusso, già redatto dal livello che lo pubblica. Il dominio del
/// flusso non interpreta il contenuto.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamEvent {
    pub event_id: StreamEventId,
    pub destination: Destination,
    pub payload: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Document {
    domain: String,
    schema_version: u32,
    event: StreamEvent,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HeaderProbe {
    domain: String,
    #[serde(default = "default_schema_version")]
    schema_version: u32,
}

fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

/// Esito della decodifica di un record: un evento del dominio `stream` oppure
/// un documento di un altro dominio, da ignorare.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decoded {
    Event(StreamEvent),
    Foreign,
}

/// Cursore opaco. Il client lo conserva e lo restituisce senza interpretarlo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Cursor(String);

impl Cursor {
    /// Ricostruisce un token ricevuto. L'hub lo verifica comunque: un token
    /// mai emesso è `invalidCursor`.
    pub fn from_token(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Cursor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Identificativo di una connessione di flusso.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StreamId(u64);

impl StreamId {
    pub fn value(self) -> u64 {
        self.0
    }
}

/// Grant di un controller: revisione e destinazioni visibili.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grants {
    revision: u64,
    destinations: BTreeSet<Destination>,
}

impl Grants {
    pub fn new(destinations: impl IntoIterator<Item = Destination>) -> Self {
        Self {
            revision: 1,
            destinations: destinations.into_iter().collect(),
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn destinations(&self) -> &BTreeSet<Destination> {
        &self.destinations
    }

    pub fn allows(&self, destination: &Destination) -> bool {
        self.destinations.contains(destination)
    }
}

/// Esito di un cambio dei grant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrantChange {
    pub controller: String,
    pub revision: u64,
    /// Falso quando le destinazioni erano già quelle richieste: nessuna
    /// revisione nuova e nessuno stream chiuso.
    pub changed: bool,
    /// Stream del controller chiusi con `grantsChanged`.
    pub closed: Vec<StreamId>,
}

/// Apertura della connessione.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hello {
    pub protocol_version: u32,
    pub grant_revision: u64,
    pub destinations: Vec<Destination>,
}

/// Snapshot coerente a una posizione del journal, limitato ai grant correnti.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub stream: StreamId,
    pub cursor: Cursor,
    pub grant_revision: u64,
    pub destinations: Vec<Destination>,
    /// Eventi visibili fino alla posizione dello snapshot, in ordine di
    /// journal. Un evento ripetuto compare una volta per pubblicazione e si
    /// scarta per identificativo nella proiezione del client.
    pub events: Vec<StreamEvent>,
}

/// Conseguenza di una pubblicazione precedente alla ripresa.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivery {
    /// Cresce di uno in uno sulla connessione.
    pub stream_seq: u64,
    pub cursor: Cursor,
    pub event: StreamEvent,
}

/// Esito di una ripresa.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resume {
    Resumed {
        stream: StreamId,
        cursor: Cursor,
        deliveries: Vec<Delivery>,
        up_to_date: bool,
    },
    ResyncRequired {
        reason: ResyncReason,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResyncReason {
    RetentionExpired,
    EpochChanged,
    GrantsChanged,
    InvalidCursor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseReason {
    GrantsChanged,
    EpochChanged,
    RetentionExpired,
    ClientDisconnected,
}

/// Motivo per cui uno stream è stato chiuso dal chiamante o dal journal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Poll {
    pub stream: StreamId,
    pub deliveries: Vec<Delivery>,
    /// Ultimo cursore consegnato, oppure quello dello snapshot se non è stato
    /// consegnato nulla.
    pub cursor: Option<Cursor>,
    /// Vero quando non restano eventi visibili oltre il cursore.
    pub up_to_date: bool,
}

/// Battito del flusso: ripete il cursore e dichiara il silenzio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heartbeat {
    pub stream: StreamId,
    pub cursor: Option<Cursor>,
    pub up_to_date: bool,
}

/// Proiezione minima del client: applica una consegna una volta sola per
/// identificativo, così una ripetizione della consegna non duplica lo stato.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Projection {
    applied: BTreeMap<StreamEventId, StreamEvent>,
}

impl Projection {
    pub fn apply(&mut self, delivery: &Delivery) -> bool {
        if self.applied.contains_key(&delivery.event.event_id) {
            return false;
        }
        self.applied
            .insert(delivery.event.event_id.clone(), delivery.event.clone());
        true
    }

    pub fn get(&self, event_id: &StreamEventId) -> Option<&StreamEvent> {
        self.applied.get(event_id)
    }

    pub fn len(&self) -> usize {
        self.applied.len()
    }

    pub fn is_empty(&self) -> bool {
        self.applied.is_empty()
    }
}

#[derive(Debug)]
pub enum StreamError {
    UnknownController,
    DuplicateController,
    UnknownStream,
    InvalidLimit,
    InvalidEvent,
    SnapshotTooLarge,
    PermissionDenied,
    Closed(CloseReason),
    TooLarge,
    UnsupportedSchema(u32),
    Encode,
    Decode,
    RevisionExhausted,
    Journal(JournalError),
}

impl std::error::Error for StreamError {}

impl fmt::Display for StreamError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownController => formatter.write_str("controller sconosciuto"),
            Self::DuplicateController => formatter.write_str("controller già registrato"),
            Self::UnknownStream => formatter.write_str("stream sconosciuto"),
            Self::InvalidLimit => formatter.write_str("limite di consegna non valido"),
            Self::InvalidEvent => formatter.write_str("evento del flusso non valido"),
            Self::SnapshotTooLarge => formatter.write_str("snapshot oltre il limite"),
            Self::PermissionDenied => formatter.write_str("destinazione non autorizzata"),
            Self::Closed(reason) => write!(formatter, "stream chiuso: {reason:?}"),
            Self::TooLarge => formatter.write_str("evento oltre il limite di 64 KiB"),
            Self::UnsupportedSchema(version) => {
                write!(formatter, "schema del flusso {version} non supportato")
            }
            Self::Encode => formatter.write_str("codifica del documento fallita"),
            Self::Decode => formatter.write_str("decodifica del documento fallita"),
            Self::RevisionExhausted => formatter.write_str("revisione dei grant esaurita"),
            Self::Journal(error) => write!(formatter, "journal: {error:?}"),
        }
    }
}

struct CursorState {
    controller: String,
    epoch: u64,
    seq: u64,
    grant_revision: u64,
}

struct StreamState {
    controller: String,
    stream_seq: u64,
    /// Ultimo evento esaminato; riprende da una posizione del cursore.
    scan: u64,
    /// Ultimo cursore consegnato: non avanza sugli eventi invisibili.
    cursor: Option<Cursor>,
    subscriptions: BTreeSet<Destination>,
    closed: Option<CloseReason>,
}

/// Hub dei flussi. I cursori e le connessioni vivono soltanto nel processo:
/// dopo un riavvio ogni cursore precedente è `invalidCursor`.
pub struct HubStream {
    seed: u64,
    next_token: u64,
    controllers: BTreeMap<String, Grants>,
    streams: BTreeMap<StreamId, StreamState>,
    next_stream: u64,
    cursors: HashMap<String, CursorState>,
}

impl Default for HubStream {
    fn default() -> Self {
        Self::new()
    }
}

impl HubStream {
    pub fn new() -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos() as u64)
            .unwrap_or(0x5eed);
        Self {
            seed,
            next_token: 0,
            controllers: BTreeMap::new(),
            streams: BTreeMap::new(),
            next_stream: 1,
            cursors: HashMap::new(),
        }
    }

    /// Registra un controller con i suoi grant iniziali.
    pub fn register(
        &mut self,
        controller: impl Into<String>,
        grants: Grants,
    ) -> Result<(), StreamError> {
        let controller = controller.into();
        if self.controllers.contains_key(&controller) {
            return Err(StreamError::DuplicateController);
        }
        self.controllers.insert(controller, grants);
        Ok(())
    }

    pub fn grants(&self, controller: &str) -> Option<&Grants> {
        self.controllers.get(controller)
    }

    /// Apertura della connessione: versione del protocollo e grant correnti.
    pub fn hello(&self, controller: &str) -> Result<Hello, StreamError> {
        let grants = self
            .controllers
            .get(controller)
            .ok_or(StreamError::UnknownController)?;
        Ok(Hello {
            protocol_version: 1,
            grant_revision: grants.revision,
            destinations: grants.destinations.iter().cloned().collect(),
        })
    }

    /// Cambio dei grant dall'amministrazione locale. La revisione avanza e
    /// ogni stream aperto del controller viene chiuso con `grantsChanged`; un
    /// insieme di destinazioni identico non cambia nulla.
    pub fn set_controller_grants(
        &mut self,
        controller: &str,
        destinations: BTreeSet<Destination>,
    ) -> Result<GrantChange, StreamError> {
        let grants = self
            .controllers
            .get_mut(controller)
            .ok_or(StreamError::UnknownController)?;
        if grants.destinations == destinations {
            return Ok(GrantChange {
                controller: controller.to_owned(),
                revision: grants.revision,
                changed: false,
                closed: Vec::new(),
            });
        }
        grants.revision = grants
            .revision
            .checked_add(1)
            .ok_or(StreamError::RevisionExhausted)?;
        grants.destinations = destinations;
        let revision = grants.revision;
        let mut closed = Vec::new();
        for (id, stream) in self.streams.iter_mut() {
            if stream.controller == controller {
                stream.subscriptions.clear();
                stream.closed = Some(CloseReason::GrantsChanged);
                closed.push(*id);
            }
        }
        Ok(GrantChange {
            controller: controller.to_owned(),
            revision,
            changed: true,
            closed,
        })
    }

    /// Sottoscrizione di dettaglio: al più quanto i grant consentono.
    pub fn subscribe(
        &mut self,
        stream: StreamId,
        destination: Destination,
    ) -> Result<(), StreamError> {
        let state = self
            .streams
            .get_mut(&stream)
            .ok_or(StreamError::UnknownStream)?;
        if let Some(reason) = state.closed {
            return Err(StreamError::Closed(reason));
        }
        let grants = self
            .controllers
            .get(&state.controller)
            .ok_or(StreamError::UnknownController)?;
        if !grants.allows(&destination) {
            return Err(StreamError::PermissionDenied);
        }
        state.subscriptions.insert(destination);
        Ok(())
    }

    /// Lettura di una destinazione: negata per un controller valido senza
    /// grant, come dopo una riduzione mentre l'evento era in coda.
    pub fn check_read(
        &self,
        controller: &str,
        destination: &Destination,
    ) -> Result<(), StreamError> {
        let grants = self
            .controllers
            .get(controller)
            .ok_or(StreamError::UnknownController)?;
        if grants.allows(destination) {
            Ok(())
        } else {
            Err(StreamError::PermissionDenied)
        }
    }

    /// Apre uno snapshot alla posizione corrente del journal.
    pub fn snapshot(
        &mut self,
        journal: &Journal,
        controller: &str,
    ) -> Result<Snapshot, StreamError> {
        let grants = self
            .controllers
            .get(controller)
            .ok_or(StreamError::UnknownController)?
            .clone();
        let epoch = journal.epoch().map_err(StreamError::Journal)?;
        let end = journal.end_position().map_err(StreamError::Journal)?;
        let stats = journal.statistics().map_err(StreamError::Journal)?;
        let mut events = Vec::new();
        let mut position = Position::new(epoch, stats.floor);
        loop {
            let page = journal
                .read_from(position, PAGE_SIZE)
                .map_err(StreamError::Journal)?;
            if page.events.is_empty() {
                break;
            }
            for record in &page.events {
                if let Decoded::Event(event) = decode(&record.payload)?
                    && grants.allows(&event.destination)
                {
                    events.push(event);
                    if events.len() > MAX_SNAPSHOT_EVENTS {
                        return Err(StreamError::SnapshotTooLarge);
                    }
                }
                position = Position::new(epoch, record.sequence);
            }
            if position.seq == page.high_water {
                break;
            }
        }
        let cursor = self.issue_cursor(controller, epoch, end.seq, grants.revision);
        let stream = self.open_stream(controller.to_owned(), end.seq, Some(cursor.clone()));
        Ok(Snapshot {
            stream,
            cursor,
            grant_revision: grants.revision,
            destinations: grants.destinations.iter().cloned().collect(),
            events,
        })
    }

    /// Riprende da un cursore. Token sconosciuto, di un altro controller, di
    /// un'altra epoch o di una revisione precedente non consegnano nulla.
    pub fn resume(
        &mut self,
        journal: &Journal,
        controller: &str,
        cursor: &Cursor,
    ) -> Result<Resume, StreamError> {
        let grants = self
            .controllers
            .get(controller)
            .ok_or(StreamError::UnknownController)?
            .clone();
        let Some(state) = self.cursors.get(cursor.as_str()) else {
            return Ok(Resume::ResyncRequired {
                reason: ResyncReason::InvalidCursor,
            });
        };
        if state.controller != controller {
            return Ok(Resume::ResyncRequired {
                reason: ResyncReason::InvalidCursor,
            });
        }
        if state.grant_revision != grants.revision {
            return Ok(Resume::ResyncRequired {
                reason: ResyncReason::GrantsChanged,
            });
        }
        let epoch = journal.epoch().map_err(StreamError::Journal)?;
        if state.epoch != epoch {
            return Ok(Resume::ResyncRequired {
                reason: ResyncReason::EpochChanged,
            });
        }
        let stats = journal.statistics().map_err(StreamError::Journal)?;
        if state.seq < stats.floor {
            return Ok(Resume::ResyncRequired {
                reason: ResyncReason::RetentionExpired,
            });
        }
        if state.seq > stats.high_water {
            return Ok(Resume::ResyncRequired {
                reason: ResyncReason::InvalidCursor,
            });
        }
        let position = state.seq;
        let stream = self.open_stream(controller.to_owned(), position, Some(cursor.clone()));
        let poll = self.poll(journal, stream, RESUME_BATCH)?;
        let resumed_cursor = poll.cursor.unwrap_or_else(|| cursor.clone());
        Ok(Resume::Resumed {
            stream,
            cursor: resumed_cursor,
            deliveries: poll.deliveries,
            up_to_date: poll.up_to_date,
        })
    }

    /// Consegna gli eventi visibili successivi, al più `limit` per chiamata.
    pub fn poll(
        &mut self,
        journal: &Journal,
        stream: StreamId,
        limit: usize,
    ) -> Result<Poll, StreamError> {
        if limit == 0 {
            return Err(StreamError::InvalidLimit);
        }
        let Self {
            seed,
            next_token,
            controllers,
            streams,
            cursors,
            ..
        } = self;
        let state = streams.get_mut(&stream).ok_or(StreamError::UnknownStream)?;
        if let Some(reason) = state.closed {
            return Err(StreamError::Closed(reason));
        }
        let controller = state.controller.clone();
        let grants = controllers
            .get(&controller)
            .ok_or(StreamError::UnknownController)?;
        let revision = grants.revision;
        let destinations = &grants.destinations;
        let epoch = journal.epoch().map_err(StreamError::Journal)?;
        let mut deliveries = Vec::new();
        let mut position = Position::new(epoch, state.scan);
        let mut up_to_date = false;
        loop {
            let page = match journal.read_from(position, PAGE_SIZE) {
                Ok(page) => page,
                Err(error) => return Err(close_from_journal(state, error)),
            };
            if page.events.is_empty() {
                up_to_date = true;
                break;
            }
            for record in &page.events {
                state.scan = record.sequence;
                let Decoded::Event(event) = decode(&record.payload)? else {
                    continue;
                };
                if !destinations.contains(&event.destination) {
                    continue;
                }
                state.stream_seq += 1;
                let cursor = issue_cursor(
                    cursors,
                    next_token,
                    *seed,
                    &controller,
                    epoch,
                    record.sequence,
                    revision,
                );
                state.cursor = Some(cursor.clone());
                deliveries.push(Delivery {
                    stream_seq: state.stream_seq,
                    cursor,
                    event,
                });
                if deliveries.len() == limit {
                    up_to_date = page.high_water == state.scan;
                    break;
                }
            }
            if deliveries.len() == limit {
                break;
            }
            if state.scan == page.high_water {
                up_to_date = true;
                break;
            }
            position = Position::new(epoch, state.scan);
        }
        Ok(Poll {
            stream,
            deliveries,
            cursor: state.cursor.clone(),
            up_to_date,
        })
    }

    /// Ripete l'ultimo cursore e dichiara se esistono eventi visibili oltre.
    /// Gli eventi invisibili vengono consumati senza emettere token.
    pub fn heartbeat(
        &mut self,
        journal: &Journal,
        stream: StreamId,
    ) -> Result<Heartbeat, StreamError> {
        let Self {
            controllers,
            streams,
            ..
        } = self;
        let state = streams.get_mut(&stream).ok_or(StreamError::UnknownStream)?;
        if let Some(reason) = state.closed {
            return Err(StreamError::Closed(reason));
        }
        let grants = controllers
            .get(&state.controller)
            .ok_or(StreamError::UnknownController)?;
        let destinations = &grants.destinations;
        let epoch = journal.epoch().map_err(StreamError::Journal)?;
        let mut position = Position::new(epoch, state.scan);
        let up_to_date;
        loop {
            let page = match journal.read_from(position, PAGE_SIZE) {
                Ok(page) => page,
                Err(error) => return Err(close_from_journal(state, error)),
            };
            if page.events.is_empty() {
                up_to_date = true;
                break;
            }
            let mut visible = false;
            for record in &page.events {
                let Decoded::Event(event) = decode(&record.payload)? else {
                    state.scan = record.sequence;
                    continue;
                };
                if destinations.contains(&event.destination) {
                    visible = true;
                    break;
                }
                state.scan = record.sequence;
            }
            if visible {
                up_to_date = false;
                break;
            }
            if state.scan == page.high_water {
                up_to_date = true;
                break;
            }
            position = Position::new(epoch, state.scan);
        }
        Ok(Heartbeat {
            stream,
            cursor: state.cursor.clone(),
            up_to_date,
        })
    }

    /// Chiude una connessione: il client sparisce, il cursore resta valido.
    pub fn disconnect(&mut self, stream: StreamId) -> Result<(), StreamError> {
        let state = self
            .streams
            .get_mut(&stream)
            .ok_or(StreamError::UnknownStream)?;
        if state.closed.is_none() {
            state.closed = Some(CloseReason::ClientDisconnected);
        }
        Ok(())
    }

    fn open_stream(&mut self, controller: String, scan: u64, cursor: Option<Cursor>) -> StreamId {
        let id = StreamId(self.next_stream);
        self.next_stream += 1;
        self.streams.insert(
            id,
            StreamState {
                controller,
                stream_seq: 0,
                scan,
                cursor,
                subscriptions: BTreeSet::new(),
                closed: None,
            },
        );
        id
    }

    fn issue_cursor(
        &mut self,
        controller: &str,
        epoch: u64,
        seq: u64,
        grant_revision: u64,
    ) -> Cursor {
        issue_cursor(
            &mut self.cursors,
            &mut self.next_token,
            self.seed,
            controller,
            epoch,
            seq,
            grant_revision,
        )
    }
}

fn close_from_journal(state: &mut StreamState, error: JournalError) -> StreamError {
    match error {
        JournalError::EpochChanged { .. } => {
            state.closed = Some(CloseReason::EpochChanged);
            StreamError::Closed(CloseReason::EpochChanged)
        }
        JournalError::RetentionExpired { .. } => {
            state.closed = Some(CloseReason::RetentionExpired);
            StreamError::Closed(CloseReason::RetentionExpired)
        }
        other => StreamError::Journal(other),
    }
}

fn issue_cursor(
    cursors: &mut HashMap<String, CursorState>,
    next_token: &mut u64,
    seed: u64,
    controller: &str,
    epoch: u64,
    seq: u64,
    grant_revision: u64,
) -> Cursor {
    *next_token += 1;
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(seed);
    hasher.write_u64(*next_token);
    let token = format!("c{:016x}", hasher.finish());
    cursors.insert(
        token.clone(),
        CursorState {
            controller: controller.to_owned(),
            epoch,
            seq,
            grant_revision,
        },
    );
    Cursor(token)
}

/// Pubblica un evento del flusso nel journal condiviso, con il dominio
/// `stream`. Restituisce la sequenza assegnata.
pub fn publish(journal: &mut Journal, event: &StreamEvent) -> Result<u64, StreamError> {
    let document = Document {
        domain: DOMAIN.to_owned(),
        schema_version: SCHEMA_VERSION,
        event: event.clone(),
    };
    let bytes = serde_json::to_vec(&document).map_err(|_| StreamError::Encode)?;
    if bytes.is_empty() || bytes.len() > MAX_EVENT_BYTES {
        return Err(StreamError::TooLarge);
    }
    let range = journal.append(&[&bytes]).map_err(StreamError::Journal)?;
    Ok(*range.end())
}

/// Decodifica un record: eventi del dominio `stream`, documenti di altri
/// domini da ignorare, schemi futuri rifiutati.
pub fn decode(payload: &[u8]) -> Result<Decoded, StreamError> {
    let probe: HeaderProbe = serde_json::from_slice(payload).map_err(|_| StreamError::Decode)?;
    if probe.domain != DOMAIN {
        return Ok(Decoded::Foreign);
    }
    if probe.schema_version != SCHEMA_VERSION {
        return Err(StreamError::UnsupportedSchema(probe.schema_version));
    }
    let document: Document = serde_json::from_slice(payload).map_err(|_| StreamError::Decode)?;
    Ok(Decoded::Event(document.event))
}
