//! Listener del canale e limiti di connessione (D13 P1).
//!
//! Il listener parla soltanto TLS 1.3: un client che invia byte non TLS, una
//! richiesta HTTP o un hostname che punta alla rete locale non ricevono alcun
//! byte applicativo e la connessione viene chiusa. I limiti del modello sono
//! applicati prima e durante l'handshake: al massimo quattro handshake in
//! corso, sedici connessioni non autenticate, otto autenticate, un timeout di
//! cinque secondi sulla fase non autenticata e un secchiello per indirizzo
//! sorgente. Oltre i limiti la connessione si chiude in silenzio.
//!
//! Il server non tiene più il listener legato alla sessione: [`Server::accept_raw`]
//! separa l'accettazione TCP dall'handshake, così il processo residente (P5)
//! accetta in un ciclo e completa l'handshake su un thread per connessione, con
//! la stessa scadenza di cinque secondi. [`Server::accept`] resta la forma
//! sincrona usata dalle prove.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rustls::{ServerConfig, ServerConnection, StreamOwned};
use socket2::{Domain, Protocol, Socket, Type};

use super::ChannelError;

/// Handshake TLS simultanei.
pub const MAX_IN_FLIGHT_HANDSHAKES: usize = 4;
/// Connessioni ammesse prima dell'autenticazione.
pub const MAX_UNAUTHENTICATED: usize = 16;
/// Connessioni autenticate simultanee.
pub const MAX_AUTHENTICATED: usize = 8;
/// Tempo massimo della fase non autenticata.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// Handshake per indirizzo al minuto.
pub const HANDSHAKE_RATE_PER_MINUTE: u32 = 30;
/// Raffica ammessa per indirizzo.
pub const HANDSHAKE_BURST: u32 = 10;
/// Secchielli per indirizzo conservati contemporaneamente.
const MAX_RATE_BUCKETS: usize = 1024;

/// Limiti del listener.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Handshake simultanei.
    pub max_in_flight_handshakes: usize,
    /// Connessioni non autenticate simultanee.
    pub max_unauthenticated: usize,
    /// Connessioni autenticate simultanee.
    pub max_authenticated: usize,
    /// Tempo massimo della fase non autenticata.
    pub handshake_timeout: Duration,
    /// Handshake per indirizzo al minuto; zero disattiva il secchiello
    /// soltanto nelle prove.
    pub rate_per_minute: u32,
    /// Raffica per indirizzo.
    pub burst: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_in_flight_handshakes: MAX_IN_FLIGHT_HANDSHAKES,
            max_unauthenticated: MAX_UNAUTHENTICATED,
            max_authenticated: MAX_AUTHENTICATED,
            handshake_timeout: HANDSHAKE_TIMEOUT,
            rate_per_minute: HANDSHAKE_RATE_PER_MINUTE,
            burst: HANDSHAKE_BURST,
        }
    }
}

impl Limits {
    /// Limiti per le prove locali: nessun secchiello, altrimenti tutti i client
    /// della prova condividono l'indirizzo di loopback.
    #[cfg(test)]
    pub(crate) fn unthrottled() -> Self {
        Self {
            rate_per_minute: 0,
            ..Self::default()
        }
    }
}

#[derive(Debug)]
struct Bucket {
    tokens: f64,
    last: Instant,
}

impl Bucket {
    fn new(limits: &Limits, now: Instant) -> Self {
        Self {
            tokens: f64::from(limits.burst),
            last: now,
        }
    }

    /// Ricarica e consuma un gettone; `false` significa raffica esaurita.
    fn take(&mut self, limits: &Limits, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        let rate = f64::from(limits.rate_per_minute) / 60.0;
        let burst = f64::from(limits.burst);
        self.tokens = (self.tokens + elapsed * rate).min(burst);
        self.last = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// Vero se la raffica è già ricaricata: il secchiello equivale a uno nuovo.
    fn is_full(&self, limits: &Limits, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        let rate = f64::from(limits.rate_per_minute) / 60.0;
        self.tokens + elapsed * rate >= f64::from(limits.burst)
    }
}

#[derive(Debug, Default)]
struct GateState {
    buckets: HashMap<IpAddr, Bucket>,
    in_flight_handshakes: usize,
    unauthenticated: usize,
    authenticated: usize,
}

#[derive(Debug)]
struct Gate {
    limits: Limits,
    state: Mutex<GateState>,
}

impl Gate {
    fn new(limits: Limits) -> Self {
        Self {
            limits,
            state: Mutex::new(GateState::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ammette una connessione non autenticata.
    fn admit(self: &Arc<Self>, source: IpAddr, now: Instant) -> Option<Admission> {
        let mut state = self.lock();
        if self.limits.rate_per_minute != 0 {
            let limits = self.limits;
            if !state.buckets.contains_key(&source) && state.buckets.len() >= MAX_RATE_BUCKETS {
                state
                    .buckets
                    .retain(|_, bucket| !bucket.is_full(&limits, now));
                if state.buckets.len() >= MAX_RATE_BUCKETS {
                    return None;
                }
            }
            let bucket = state
                .buckets
                .entry(source)
                .or_insert_with(|| Bucket::new(&limits, now));
            if !bucket.take(&limits, now) {
                return None;
            }
        }
        if state.unauthenticated >= self.limits.max_unauthenticated
            || state.in_flight_handshakes >= self.limits.max_in_flight_handshakes
        {
            return None;
        }
        state.unauthenticated += 1;
        state.in_flight_handshakes += 1;
        Some(Admission {
            gate: Arc::clone(self),
            authenticated: false,
        })
    }
}

/// Connessione ammessa: i contatori tornano indietro all'uscita.
struct Admission {
    gate: Arc<Gate>,
    authenticated: bool,
}

impl Admission {
    /// Passa dal conteggio non autenticato a quello autenticato.
    fn authenticate(&mut self) -> bool {
        let mut state = self.gate.lock();
        if state.authenticated >= self.gate.limits.max_authenticated {
            return false;
        }
        state.in_flight_handshakes = state.in_flight_handshakes.saturating_sub(1);
        state.unauthenticated = state.unauthenticated.saturating_sub(1);
        state.authenticated += 1;
        self.authenticated = true;
        true
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        if self.authenticated {
            let mut state = self.gate.lock();
            state.authenticated = state.authenticated.saturating_sub(1);
            self.authenticated = false;
        } else {
            let mut state = self.gate.lock();
            state.in_flight_handshakes = state.in_flight_handshakes.saturating_sub(1);
            state.unauthenticated = state.unauthenticated.saturating_sub(1);
        }
    }
}

/// Listener del canale con la configurazione TLS e i limiti.
pub struct Server {
    listener: TcpListener,
    config: Arc<ServerConfig>,
    gate: Arc<Gate>,
}

impl fmt::Debug for Server {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Server")
            .field("port", &self.port())
            .finish_non_exhaustive()
    }
}

impl Server {
    /// Apre l'ascolto su tutte le interfacce.
    ///
    /// La preferenza è un socket IPv6 con `IPV6_V6ONLY=0` impostato
    /// esplicitamente, che accetta anche IPv4 mappato — su Windows il valore
    /// predefinito è il contrario —; se IPv6 non è disponibile si ripiega su
    /// `0.0.0.0`. Una porta occupata è un errore esplicito: la collisione si
    /// verifica all'avvio, non si nasconde.
    pub fn bind(
        port: u16,
        config: Arc<ServerConfig>,
        limits: Limits,
    ) -> Result<Self, ChannelError> {
        let listener = match dual_stack_listener(port) {
            Ok(listener) => listener,
            Err(ipv6_error) => TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).map_err(|_| {
                ChannelError::Bind {
                    port,
                    source: ipv6_error,
                }
            })?,
        };
        Ok(Self {
            listener,
            config,
            gate: Arc::new(Gate::new(limits)),
        })
    }

    /// Porta effettiva dell'ascolto.
    pub fn port(&self) -> u16 {
        self.listener
            .local_addr()
            .map(|address| address.port())
            .unwrap_or(0)
    }

    /// Modalità bloccante o non bloccante del listener (D15).
    ///
    /// Il processo residente lo pone non bloccante perché il suo ciclo di
    /// accettazione possa uscire sulla richiesta di arresto ordinato invece di
    /// restare dentro `accept`; [`Self::accept`] e [`Self::accept_raw`] restano
    /// le forme sincrone quando il listener è bloccante, come nelle prove. Le
    /// connessioni accettate sono sempre riportate allo stato bloccante.
    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        self.listener.set_nonblocking(nonblocking)
    }

    /// Indirizzo legato dal listener: `[::]:porta` con il socket dual-stack,
    /// `0.0.0.0:porta` dopo il ripiego. Le prove ne traggono il loopback della
    /// stessa famiglia, senza presumere quella dell'ascolto.
    #[cfg(test)]
    pub(crate) fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Accetta una connessione e completa l'handshake.
    ///
    /// `Ok(None)` significa connessione rifiutata dai limiti o dall'handshake:
    /// nessun byte applicativo è stato scritto. Gli errori del sistema
    /// operativo nella sola `accept` restano errori.
    pub fn accept(&self) -> io::Result<Option<Session>> {
        match self.accept_raw()? {
            Some(accepted) => accepted.handshake(),
            None => Ok(None),
        }
    }

    /// Accetta una connessione e la ammette nei limiti, senza handshake.
    ///
    /// È la prima metà di [`Self::accept`]: il processo residente accetta in un
    /// ciclo e completa l'handshake su un thread per connessione, così una
    /// connessione lenta non trattiene l'accettazione delle successive e la
    /// scadenza di cinque secondi resta quella dell'handshake. `Ok(None)`
    /// significa connessione rifiutata dai limiti e già chiusa: nessun byte
    /// applicativo. Con un listener non bloccante ([`Self::set_nonblocking`]) la
    /// mancanza di connessioni è l'errore `WouldBlock`.
    pub fn accept_raw(&self) -> io::Result<Option<Accepted>> {
        let (stream, address) = self.listener.accept()?;
        // Su BSD e macOS lo stato non bloccante del listener è ereditato dal
        // socket accettato: la connessione torna bloccante, perché le sue
        // letture e scritture si governano con le scadenze.
        stream.set_nonblocking(false)?;
        let Some(admission) = self.gate.admit(address.ip(), Instant::now()) else {
            drop(stream);
            return Ok(None);
        };
        Ok(Some(Accepted {
            stream,
            peer: address,
            config: Arc::clone(&self.config),
            admission,
        }))
    }
}

/// Connessione TCP ammessa dai limiti, prima dell'handshake TLS.
///
/// I contatori dell'ammissione tornano indietro quando la connessione finisce,
/// comunque finisca: handshake fallito o sessione chiusa.
pub struct Accepted {
    stream: TcpStream,
    peer: SocketAddr,
    config: Arc<ServerConfig>,
    admission: Admission,
}

impl fmt::Debug for Accepted {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Accepted")
            .field("peer", &self.peer)
            .finish_non_exhaustive()
    }
}

impl Accepted {
    /// Indirizzo del peer della connessione.
    pub fn peer(&self) -> SocketAddr {
        self.peer
    }

    /// Completa l'handshake TLS 1.3 con la scadenza della fase non
    /// autenticata.
    ///
    /// `Ok(None)` significa handshake fallito o rifiutato dai limiti:
    /// nessun byte applicativo. `Ok(Some(session))` è una sessione
    /// autenticata che non dipende più dal [`Server`].
    pub fn handshake(self) -> io::Result<Option<Session>> {
        let Self {
            stream,
            peer,
            config,
            mut admission,
        } = self;
        let timeout = admission.gate.limits.handshake_timeout;
        if stream.set_read_timeout(Some(timeout)).is_err()
            || stream.set_write_timeout(Some(timeout)).is_err()
        {
            return Ok(None);
        }
        let Some(connection) = ServerConnection::new(config).ok() else {
            return Ok(None);
        };
        let mut stream = StreamOwned::new(connection, stream);
        if stream.conn.complete_io(&mut stream.sock).is_err() {
            return Ok(None);
        }
        if !admission.authenticate() {
            return Ok(None);
        }
        let _ = stream.sock.set_read_timeout(None);
        let _ = stream.sock.set_write_timeout(None);
        Ok(Some(Session {
            stream,
            peer,
            _admission: admission,
        }))
    }
}

/// Crea il listener IPv6 dual-stack prima del bind.
///
/// `socket2` è necessario perché `std` non espone `IPV6_V6ONLY`: senza il
/// valore esplicito un host Windows resterebbe raggiungibile soltanto via
/// IPv6. Il backlog coincide con quello usato da `std`.
fn dual_stack_listener(port: u16) -> io::Result<TcpListener> {
    let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
    socket.set_only_v6(false)?;
    // Dopo un arresto ordinato con connessioni aperte, su Linux la porta resta
    // in `FIN_WAIT_2` o `TIME_WAIT` per circa un minuto e un riavvio subito
    // dopo fallirebbe con `EADDRINUSE`. Su Unix `SO_REUSEADDR` ammette il bind
    // in quegli stati ma non accanto a un listener attivo. Su Windows lo stesso
    // flag consentirebbe di sottrarre una porta in ascolto, quindi non si usa.
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    socket.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)).into())?;
    socket.listen(128)?;
    Ok(TcpListener::from(socket))
}

/// Connessione autenticata.
///
/// Il `Drop` riporta il conteggio delle connessioni autenticate; la sessione
/// non espone la configurazione TLS e non può parlare altro che il flusso
/// applicativo (P4).
pub struct Session {
    stream: StreamOwned<ServerConnection, TcpStream>,
    peer: SocketAddr,
    _admission: Admission,
}

impl fmt::Debug for Session {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Session")
            .field("peer", &self.peer)
            .finish_non_exhaustive()
    }
}

impl Read for Session {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buffer)
    }
}

impl Write for Session {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.stream.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

impl Session {
    /// Indirizzo del peer autenticato.
    pub fn peer(&self) -> SocketAddr {
        self.peer
    }

    /// Chiave pubblica compressa presentata dal client, se il certificato è
    /// P-256. `None` significa certificato assente o chiave non ammessa: la
    /// sessione non va riconosciuta e il chiamante chiude in silenzio.
    pub fn peer_spki(&self) -> Option<[u8; super::cert::COMPRESSED_KEY_BYTES]> {
        let certificate = self.stream.conn.peer_certificates()?.first()?;
        super::cert::compressed_spki(certificate.as_ref()).ok()
    }

    /// Imposta la scadenza delle letture dopo l'autenticazione.
    ///
    /// Il servizio della superficie B (P4) alterna letture con scadenza breve e
    /// scritture delle consegne: una lettura che scade non consuma il frame
    /// successivo e non perde i byte già letti, che il servizio conserva.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.stream.sock.set_read_timeout(timeout)
    }

    /// Imposta la scadenza delle scritture dopo l'autenticazione.
    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.stream.sock.set_write_timeout(timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv6Addr;

    #[test]
    fn the_bucket_table_is_bounded_and_reclaims_full_buckets() {
        let gate = Arc::new(Gate::new(Limits::default()));
        let now = Instant::now();
        for index in 0..MAX_RATE_BUCKETS {
            let source = IpAddr::V6(Ipv6Addr::from(index as u128 + 1));
            assert!(gate.admit(source, now).is_some());
        }
        let overflow = IpAddr::V6(Ipv6Addr::from(MAX_RATE_BUCKETS as u128 + 1));
        assert!(gate.admit(overflow, now).is_none());
        assert!(gate.admit(IpAddr::V6(Ipv6Addr::from(1u128)), now).is_some());
        let later = now + Duration::from_secs(20);
        assert!(gate.admit(overflow, later).is_some());
    }
}
