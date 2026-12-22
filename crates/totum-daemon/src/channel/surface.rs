//! Superficie B sul canale del controller (D13 P4).
//!
//! Dopo la prima consegna la stessa sessione TLS parla gli stessi messaggi di
//! M3.2 — `streamOpen`, ripresa, consegne, heartbeat, comandi e consultazioni —
//! a nome del controller reale invece di `local-test`. Il modulo ha due lati:
//!
//! - [`serve_connection`] è il thread della connessione: legge i frame con una
//!   scadenza breve, così alterna le letture con la scrittura delle consegne,
//!   e non tocca mai l'hub; parla con esso soltanto per canali;
//! - [`Broker`] vive sul thread dell'hub, come il servizio di M3 (AD-029):
//!   tiene un [`Service`](crate::controller::Service) per connessione, registra
//!   o aggiorna i grant del controller nel nucleo e fa girare gli stream.
//!
//! Regole:
//!
//! - il primo frame della superficie deve essere `streamOpen`, poi valgono le
//!   regole della conversazione di M3 (un solo stream aperto, comandi soltanto
//!   su uno stream aperto, `resyncRequired` non correlato a una chiusura), e
//!   da N3 (AD-059) anche `startSession` e `listProjects` viaggiano
//!   soltanto a stream aperto, con una ricevuta di rifiuto che non chiude;
//! - una connessione porta l'identità riconosciuta dallo SPKI: il broker la
//!   registra nell'hub con i grant correnti del registro o li aggiorna se la
//!   voce è già nota, senza mai duplicarla;
//! - una riduzione dei grant chiude gli stream come in D9: al client arriva
//!   `resyncRequired` con `grantsChanged` e la connessione resta aperta per un
//!   nuovo snapshot;
//! - la voce è riletta dal registro a intervalli: se è revocata l'hub scrive
//!   soltanto `appError revoked` e chiude, se è sparita chiude in silenzio,
//!   e se i grant sono cambiati li applica all'hub;
//! - una lettura che scade non consuma il frame successivo: i byte già letti
//!   restano nel buffer del lettore e un frame iniziato deve completarsi entro
//!   [`EXCHANGE_TIMEOUT`](crate::admin::EXCHANGE_TIMEOUT);
//! - un controller che se ne va è una connessione chiusa, non un guasto: che
//!   l'hub lo scopra leggendo — fine del flusso, con o senza `close_notify`,
//!   o un collegamento azzerato — o scrivendogli una consegna che non
//!   leggerà mai. Su Windows la scoperta può arrivare con la scrittura, che
//!   fallisce subito, mentre su Unix la stessa scrittura riesce in locale e
//!   l'errore arriva alla lettura successiva;
//! - l'hub resta il solo proprietario di journal e stream: questo modulo non
//!   introduce un secondo percorso di scrittura.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

use totum_contract::decode;
use totum_contract::frame::{FrameError, write_frame};
use totum_contract::limits::MAX_MESSAGE_BYTES;
use totum_contract::message::{Body, ControllerMessage};

use crate::administration::{AdminError, load_registry};
use crate::controller::service::{ConnId, Request as ServiceRequest};
use crate::controller::{Frame, OUTBOUND_CAPACITY, Service};
use crate::controller_registry::{ControllerGrants, ControllerState, hex_lower};
use crate::hub::{Hub, HubError, involves_a_write};
use crate::platform::SharedRoot;

use super::access;
use super::server::Session;

/// Attesa massima di una lettura prima di servire le consegne.
pub const READ_TICK: Duration = Duration::from_millis(100);
/// Intervallo di rilettura del registro durante la connessione.
pub const REGISTRY_RECHECK: Duration = Duration::from_secs(1);

static NEXT_CONNECTION: AtomicU64 = AtomicU64::new(0);

/// Identificativo di una connessione sul canale, unico nel processo.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Connection(u64);

impl Connection {
    fn next() -> Self {
        Self(
            NEXT_CONNECTION
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_add(1),
        )
    }

    fn id(self) -> ConnId {
        ConnId::new(self.0)
    }
}

/// Richiesta del thread di una connessione al thread dell'hub.
#[derive(Debug)]
pub enum Request {
    /// Prima richiesta della connessione: l'identità riconosciuta e il canale
    /// in uscita. I grant non viaggiano: il thread dell'hub li rilegge dal
    /// registro quando serve la richiesta (AD-071).
    Attach {
        conn: Connection,
        controller: String,
        link: SyncSender<Frame>,
    },
    /// Uno `streamOpen` del client.
    Stream {
        conn: Connection,
        open: totum_contract::surface_b::StreamOpen,
        request: totum_contract::ids::MessageId,
    },
    /// Un comando del controller.
    Submit {
        conn: Connection,
        submit: totum_contract::surface_b::CommandSubmit,
    },
    /// L'avvio di una sessione dal controller (N3, AD-059).
    Start {
        conn: Connection,
        start: totum_contract::surface_b::StartSession,
    },
    /// L'elenco dei progetti in cui il controller può avviare (N3, AD-059).
    Projects {
        conn: Connection,
        request: totum_contract::ids::MessageId,
    },
    /// La consultazione di un comando.
    Lookup {
        conn: Connection,
        lookup: totum_contract::surface_b::CommandLookup,
    },
    /// I grant della voce sono cambiati nel registro: il thread dell'hub li
    /// rilegge da lì.
    Grants { conn: Connection },
    /// La connessione è terminata.
    Detach { conn: Connection },
}

/// Canale verso il thread dell'hub, condiviso dai thread delle connessioni.
#[derive(Clone, Debug)]
pub struct Sink(Arc<SyncSender<Request>>);

impl Sink {
    /// Costruisce il canale dalla parte che il broker attende.
    pub fn new(sender: SyncSender<Request>) -> Self {
        Self(Arc::new(sender))
    }

    fn send(&self, request: Request) -> bool {
        self.0.send(request).is_ok()
    }
}

/// Esito dell'aver servito una connessione.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    /// Il client o il servizio hanno chiuso la connessione.
    Closed,
    /// La voce è stata revocata durante la connessione: è stato scritto il
    /// solo `appError revoked`.
    Revoked,
    /// La chiave presentata non appartiene a una voce attiva: nessun byte
    /// applicativo.
    Unknown,
}

/// Guasto della connessione della superficie B.
#[derive(Debug)]
pub enum SurfaceError {
    /// Lettura o scrittura fallita sul trasporto.
    Io(io::Error),
    /// Il frame dichiara zero byte o supera il limite del contratto.
    InvalidFrame { detail: String },
    /// Un frame iniziato non si è completato entro la scadenza.
    FrameTimeout,
    /// Il documento non supera la decodifica del contratto.
    Decode { detail: String },
    /// Il messaggio non appartiene alla conversazione.
    Conversation,
    /// Il registro non è leggibile all'inizio della connessione.
    Administration(AdminError),
    /// Il canale verso l'hub è chiuso.
    HubClosed,
}

impl fmt::Display for SurfaceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "trasporto della superficie B: {error}"),
            Self::InvalidFrame { detail } => {
                write!(formatter, "frame della superficie B non valido: {detail}")
            }
            Self::FrameTimeout => {
                formatter.write_str("frame della superficie B incompleto entro la scadenza")
            }
            Self::Decode { detail } => {
                write!(
                    formatter,
                    "documento della superficie B non valido: {detail}"
                )
            }
            Self::Conversation => {
                formatter.write_str("messaggio fuori dalla conversazione della superficie B")
            }
            Self::Administration(error) => write!(formatter, "registro non leggibile: {error}"),
            Self::HubClosed => formatter.write_str("hub non più raggiungibile"),
        }
    }
}

impl std::error::Error for SurfaceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Administration(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for SurfaceError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<AdminError> for SurfaceError {
    fn from(error: AdminError) -> Self {
        Self::Administration(error)
    }
}

/// Broker delle connessioni sul thread dell'hub.
///
/// Da AD-071 il registro è l'unica verità anche qui: le richieste `Attach` e
/// `Grants` non portano i grant che il thread della connessione ha letto —
/// potrebbero essere quelli di prima di un cambio applicato dall'amministrazione
/// —, e il broker rilegge stato e grant della voce quando le serve. Una voce
/// che non è più attiva chiude la connessione; una lettura che fallisce pure,
/// perché un hub che non sa quali grant dare non ne dà nessuno.
#[derive(Debug)]
pub struct Broker {
    shared: SharedRoot,
    links: BTreeMap<ConnId, Entry>,
}

#[derive(Debug)]
struct Entry {
    controller: String,
    service: Service,
    /// Canale in uscita finché la connessione non ha aperto lo stream: il
    /// primo `streamOpen` lo passa al servizio, che da lì in poi è l'unico a
    /// tenerlo. Rilasciarlo chiude la connessione.
    link: Option<SyncSender<Frame>>,
    opened: bool,
}

impl Broker {
    /// Broker senza connessioni, sulla radice da cui rilegge il registro.
    pub fn new(shared: SharedRoot) -> Self {
        Self {
            shared,
            links: BTreeMap::new(),
        }
    }

    /// Stato e grant correnti di una voce, come li dice il registro ora:
    /// `None` se la voce non c'è, non è attiva o il registro non si legge.
    fn current_grants(&self, controller: &str) -> Option<ControllerGrants> {
        let registry = load_registry(self.shared.verified_root()).ok()?;
        let entry = registry.get(controller)?;
        (entry.state == ControllerState::Active).then(|| entry.grants.clone())
    }

    /// Numero di connessioni note.
    pub fn connections(&self) -> usize {
        self.links.len()
    }

    /// Vero se una connessione ha uno stream aperto.
    pub fn has_streams(&self) -> bool {
        self.links.values().any(|entry| entry.service.has_streams())
    }

    /// Serve una richiesta di un thread di connessione. `Err` soltanto quando
    /// l'errore coinvolge una scrittura e l'hub va bloccato: ogni altro esito,
    /// compresa la chiusura di una sola connessione, è gestito qui.
    pub fn serve(&mut self, hub: &mut Hub, request: Request, now: Instant) -> Result<(), HubError> {
        match request {
            Request::Attach {
                conn,
                controller,
                link,
            } => {
                if self.links.contains_key(&conn.id()) {
                    return Ok(());
                }
                // AD-071: i grant sono quelli del registro adesso, non quelli
                // che la connessione ha letto prima che l'amministrazione
                // cambiasse la voce; una voce non più attiva non si collega.
                let Some(grants) = self.current_grants(&controller) else {
                    eprintln!(
                        "totum-daemon: controller {controller} non è più attivo nel registro; la connessione è chiusa"
                    );
                    return Ok(());
                };
                match hub.sync_controller(&controller, grants) {
                    Ok(()) => {
                        self.links.insert(
                            conn.id(),
                            Entry {
                                service: Service::new(controller.clone()),
                                controller,
                                link: Some(link),
                                opened: false,
                            },
                        );
                    }
                    Err(error) => {
                        if involves_a_write(&error) {
                            return Err(error);
                        }
                        eprintln!(
                            "totum-daemon: controller {controller} non registrato sul canale: {error}; la connessione è chiusa"
                        );
                    }
                }
                Ok(())
            }
            Request::Grants { conn } => {
                let Some(entry) = self.links.get(&conn.id()) else {
                    return Ok(());
                };
                let controller = entry.controller.clone();
                // Come per l'attacco: i grant sono quelli del registro adesso.
                let Some(grants) = self.current_grants(&controller) else {
                    eprintln!(
                        "totum-daemon: controller {controller} non è più attivo nel registro; la connessione è chiusa"
                    );
                    self.links.remove(&conn.id());
                    return Ok(());
                };
                match hub.sync_controller(&controller, grants) {
                    Ok(()) => Ok(()),
                    Err(error) => {
                        self.links.remove(&conn.id());
                        if involves_a_write(&error) {
                            return Err(error);
                        }
                        eprintln!(
                            "totum-daemon: grant del controller {controller} non applicabili: {error}; la connessione è chiusa"
                        );
                        Ok(())
                    }
                }
            }
            Request::Detach { conn } => {
                if let Some(mut entry) = self.links.remove(&conn.id()) {
                    let _ = entry.service.serve(
                        hub,
                        ServiceRequest::Disconnect { conn: conn.id() },
                        now,
                    );
                }
                Ok(())
            }
            Request::Stream {
                conn,
                open,
                request,
            } => {
                let Some(entry) = self.links.get_mut(&conn.id()) else {
                    return Ok(());
                };
                let request = if entry.opened {
                    ServiceRequest::Stream {
                        conn: conn.id(),
                        open,
                        request,
                    }
                } else {
                    let Some(link) = entry.link.take() else {
                        return Ok(());
                    };
                    entry.opened = true;
                    ServiceRequest::Open {
                        conn: conn.id(),
                        link,
                        open,
                        request,
                    }
                };
                entry.service.serve(hub, request, now)
            }
            Request::Submit { conn, submit } => {
                let Some(entry) = self.links.get_mut(&conn.id()) else {
                    return Ok(());
                };
                entry.service.serve(
                    hub,
                    ServiceRequest::Submit {
                        conn: conn.id(),
                        submit,
                    },
                    now,
                )
            }
            Request::Start { conn, start } => {
                let Some(entry) = self.links.get_mut(&conn.id()) else {
                    return Ok(());
                };
                entry.service.serve(
                    hub,
                    ServiceRequest::Start {
                        conn: conn.id(),
                        start,
                    },
                    now,
                )
            }
            Request::Projects { conn, request } => {
                let Some(entry) = self.links.get_mut(&conn.id()) else {
                    return Ok(());
                };
                entry.service.serve(
                    hub,
                    ServiceRequest::Projects {
                        conn: conn.id(),
                        request,
                    },
                    now,
                )
            }
            Request::Lookup { conn, lookup } => {
                let Some(entry) = self.links.get_mut(&conn.id()) else {
                    return Ok(());
                };
                entry.service.serve(
                    hub,
                    ServiceRequest::Lookup {
                        conn: conn.id(),
                        lookup,
                    },
                    now,
                )
            }
        }
    }

    /// Chiude le connessioni di un controller che l'hub ha dimenticato
    /// (AD-071): i suoi canali in uscita sono rilasciati e i thread delle
    /// connessioni li vedono chiusi. Vero se c'era almeno una connessione.
    pub fn disconnect_controller(&mut self, hub: &mut Hub, controller: &str) -> bool {
        let ids: Vec<ConnId> = self
            .links
            .iter()
            .filter(|(_, entry)| entry.controller == controller)
            .map(|(id, _)| *id)
            .collect();
        let found = !ids.is_empty();
        for id in ids {
            if let Some(mut entry) = self.links.remove(&id) {
                let _ = entry.service.serve(
                    hub,
                    ServiceRequest::Disconnect { conn: id },
                    Instant::now(),
                );
            }
        }
        found
    }

    /// Un giro degli stream aperti: consegne e battiti. Vero se almeno una
    /// connessione ha consegnato qualcosa.
    pub fn poll(&mut self, hub: &mut Hub, now: Instant) -> bool {
        let mut delivered = false;
        for entry in self.links.values_mut() {
            if entry.service.has_streams() {
                delivered |= entry.service.poll(hub, now);
            }
        }
        delivered
    }
}

/// Serve la superficie B su una sessione autenticata e già consegnata.
///
/// L'identità è quella dello SPKI riconosciuto: una voce non attiva produce il
/// solo `appError revoked` e una chiave sconosciuta chiude in silenzio.
pub fn serve_connection(
    shared: &SharedRoot,
    session: &mut Session,
    sink: &Sink,
) -> Result<Outcome, SurfaceError> {
    let Some(spki) = session.peer_spki() else {
        return Ok(Outcome::Unknown);
    };
    // La lettura del registro non occupa lo slot dell'amministrazione: le
    // connessioni sono simultanee e ognuna verifica soltanto l'identità.
    let registry = load_registry(shared.verified_root())?;
    let public_key = hex_lower(&spki);
    let Some(controller) = registry.by_public_key(&public_key) else {
        return Ok(Outcome::Unknown);
    };
    if controller.state != ControllerState::Active {
        access::refuse(session, access::REVOKED_CODE)?;
        return Ok(Outcome::Revoked);
    }
    let controller_id = controller.id.clone();
    let mut grants = controller.grants.clone();
    drop(registry);

    let conn = Connection::next();
    let (outbound, inbound) = sync_channel::<Frame>(OUTBOUND_CAPACITY);
    if !sink.send(Request::Attach {
        conn,
        controller: controller_id.clone(),
        link: outbound,
    }) {
        return Ok(Outcome::Closed);
    }
    if session.set_read_timeout(Some(READ_TICK)).is_err()
        || session
            .set_write_timeout(Some(crate::controller::WRITE_TIMEOUT))
            .is_err()
    {
        let _ = sink.send(Request::Detach { conn });
        return Ok(Outcome::Closed);
    }

    let mut reader = Reader::default();
    let mut opened = false;
    let mut last_check = Instant::now();
    let outcome: Result<Outcome, SurfaceError> = 'connection: loop {
        // Le consegne dell'hub vanno scritte prima di tornare ad attendere il
        // client: il canale in uscita è l'unico legame con il broker. Una
        // consegna a un controller che se n'è già andato chiude la
        // connessione come la lettura che lo trova: l'hub ne produce ancora
        // per un po' dopo l'ultimo comando del client, e chi ne scrive una a
        // un socket senza più peer lo scopre qui, su Windows con un errore
        // subito, su Unix soltanto alla lettura che segue.
        loop {
            match inbound.try_recv() {
                Ok(frame) => match write_frame(session, &frame) {
                    Ok(()) => {}
                    Err(FrameError::Io(error)) if departed(&error) => {
                        break 'connection Ok(Outcome::Closed);
                    }
                    Err(error) => {
                        break 'connection Err(SurfaceError::Io(io::Error::other(error)));
                    }
                },
                Err(TryRecvError::Empty) => break,
                // Il broker ha chiuso la connessione: nessuna risposta.
                Err(TryRecvError::Disconnected) => break 'connection Ok(Outcome::Closed),
            }
        }
        let next = match reader.next(session) {
            Ok(next) => next,
            Err(error) => break 'connection Err(error),
        };
        match next {
            Next::Frame(document) => {
                let message = match decode(&document) {
                    Ok(message) => message,
                    Err(error) => {
                        break 'connection Err(SurfaceError::Decode {
                            detail: error.to_string(),
                        });
                    }
                };
                let request = match (opened, message.body) {
                    (false, Body::Controller(ControllerMessage::StreamOpen(open))) => {
                        opened = true;
                        Request::Stream {
                            conn,
                            open,
                            request: message.envelope.message_id,
                        }
                    }
                    (true, Body::Controller(ControllerMessage::StreamOpen(open))) => {
                        Request::Stream {
                            conn,
                            open,
                            request: message.envelope.message_id,
                        }
                    }
                    (true, Body::Controller(ControllerMessage::CommandSubmit(submit))) => {
                        Request::Submit { conn, submit }
                    }
                    (true, Body::Controller(ControllerMessage::StartSession(start))) => {
                        Request::Start { conn, start }
                    }
                    (true, Body::Controller(ControllerMessage::ListProjects(_))) => {
                        Request::Projects {
                            conn,
                            request: message.envelope.message_id,
                        }
                    }
                    (true, Body::Controller(ControllerMessage::CommandLookup(lookup))) => {
                        Request::Lookup { conn, lookup }
                    }
                    _ => break 'connection Err(SurfaceError::Conversation),
                };
                if !sink.send(request) {
                    break 'connection Ok(Outcome::Closed);
                }
            }
            Next::Idle => {}
            Next::Closed => break 'connection Ok(Outcome::Closed),
        }
        if last_check.elapsed() >= REGISTRY_RECHECK {
            last_check = Instant::now();
            match recheck(shared, &public_key, &mut grants) {
                Ok(Recheck::Active) => {}
                Ok(Recheck::Changed) => {
                    if !sink.send(Request::Grants { conn }) {
                        break 'connection Ok(Outcome::Closed);
                    }
                }
                Ok(Recheck::Revoked) => {
                    if let Err(error) = access::refuse(session, access::REVOKED_CODE) {
                        break 'connection Err(SurfaceError::Io(error));
                    }
                    break 'connection Ok(Outcome::Revoked);
                }
                Ok(Recheck::Gone) => break 'connection Ok(Outcome::Closed),
                // Un registro momentaneamente illeggibile non decide nulla:
                // si riprova al controllo successivo.
                Err(_) => {}
            }
        }
    };
    let _ = sink.send(Request::Detach { conn });
    outcome
}

enum Recheck {
    Active,
    Changed,
    Revoked,
    Gone,
}

fn recheck(
    shared: &SharedRoot,
    public_key: &str,
    grants: &mut ControllerGrants,
) -> Result<Recheck, AdminError> {
    let registry = load_registry(shared.verified_root())?;
    let Some(controller) = registry.by_public_key(public_key) else {
        return Ok(Recheck::Gone);
    };
    if controller.state != ControllerState::Active {
        return Ok(Recheck::Revoked);
    }
    if controller.grants == *grants {
        return Ok(Recheck::Active);
    }
    *grants = controller.grants.clone();
    Ok(Recheck::Changed)
}

/// Prossimo esito di una lettura.
enum Next {
    /// Un frame completo, senza il prefisso.
    Frame(Vec<u8>),
    /// Nessun dato entro la scadenza della lettura.
    Idle,
    /// Il client ha chiuso.
    Closed,
}

/// Vero se un errore del trasporto dice che il controller è andato via: una
/// fine del flusso — con o senza `close_notify` —, un collegamento azzerato o
/// interrotto dal peer o dallo stack locale, un socket senza più una
/// connessione sotto. Vale per la lettura e per la scrittura: su Windows una
/// consegna scritta a un client già chiuso fallisce subito con
/// `ConnectionAborted` o `ConnectionReset`, su Unix la stessa scritta riesce e
/// l'errore arriva all'operazione successiva, come `BrokenPipe`. Un errore
/// che non è di queste specie — la scadenza di una scrittura, un frame oltre
/// il limite — resta un guasto della connessione.
fn departed(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::UnexpectedEof
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::NotConnected
    )
}

/// Lettore incrementale: una lettura che scade non perde i byte già letti.
#[derive(Default)]
struct Reader {
    pending: Vec<u8>,
    started: Option<Instant>,
}

impl Reader {
    fn next(&mut self, session: &mut Session) -> Result<Next, SurfaceError> {
        loop {
            if let Some(frame) = self.take()? {
                return Ok(Next::Frame(frame));
            }
            let mut buffer = [0u8; 16 * 1024];
            match session.read(&mut buffer) {
                Ok(0) => return Ok(Next::Closed),
                Ok(read) => {
                    if self.started.is_none() {
                        self.started = Some(Instant::now());
                    }
                    self.pending.extend_from_slice(&buffer[..read]);
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    if self
                        .started
                        .is_some_and(|started| started.elapsed() > crate::admin::EXCHANGE_TIMEOUT)
                    {
                        return Err(SurfaceError::FrameTimeout);
                    }
                    return Ok(Next::Idle);
                }
                // Un controller chiuso senza `close_notify` (processo terminato
                // o stream rilasciato) è una connessione chiusa: nessun frame
                // parziale è stato consegnato e non c'è nulla da conservare.
                Err(error) if departed(&error) => return Ok(Next::Closed),
                Err(error) => return Err(SurfaceError::Io(error)),
            }
        }
    }

    fn take(&mut self) -> Result<Option<Vec<u8>>, SurfaceError> {
        if self.pending.len() < totum_contract::frame::HEADER_BYTES {
            return Ok(None);
        }
        let length = u32::from_be_bytes([
            self.pending[0],
            self.pending[1],
            self.pending[2],
            self.pending[3],
        ]) as usize;
        if length == 0 {
            return Err(SurfaceError::InvalidFrame {
                detail: "frame con zero byte".to_owned(),
            });
        }
        if length > MAX_MESSAGE_BYTES {
            return Err(SurfaceError::InvalidFrame {
                detail: format!("frame di {length} byte oltre il limite di {MAX_MESSAGE_BYTES}"),
            });
        }
        if self.pending.len() < totum_contract::frame::HEADER_BYTES + length {
            return Ok(None);
        }
        let document = self.pending
            [totum_contract::frame::HEADER_BYTES..totum_contract::frame::HEADER_BYTES + length]
            .to_vec();
        self.pending
            .drain(..totum_contract::frame::HEADER_BYTES + length);
        self.started = None;
        Ok(Some(document))
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::departed;

    /// Le specie che dicono che il controller è andato via sono le stesse per
    /// la lettura e per la scrittura; una scadenza o un errore che non parla
    /// del peer restano un guasto della connessione.
    #[test]
    fn a_departure_is_recognized_the_same_way_on_reads_and_writes() {
        for kind in [
            io::ErrorKind::UnexpectedEof,
            io::ErrorKind::ConnectionReset,
            io::ErrorKind::ConnectionAborted,
            io::ErrorKind::BrokenPipe,
            io::ErrorKind::NotConnected,
        ] {
            assert!(
                departed(&io::Error::new(kind, "controllore andato")),
                "{kind:?}"
            );
        }
        for kind in [
            io::ErrorKind::TimedOut,
            io::ErrorKind::WouldBlock,
            io::ErrorKind::WriteZero,
            io::ErrorKind::Interrupted,
            io::ErrorKind::Other,
        ] {
            assert!(!departed(&io::Error::new(kind, "altro")), "{kind:?}");
        }
    }
}
