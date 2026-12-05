//! Listener dell'endpoint del controller (M3.2, AD-032).
//!
//! Il listener accetta connessioni sul socket `controller.sock` e serve
//! soltanto la conversazione della superficie B descritta in
//! [`super`]. Al più [`MAX_CONTROLLER_CONNECTIONS`] connessioni sono servite
//! contemporaneamente; le eccedenti sono chiuse subito, senza risposta. Ogni
//! connessione ha due thread: uno legge i frame del client e li passa al
//! thread dell'hub con [`HubHandle`], l'altro scrive sulla connessione i frame
//! che l'hub accoda sul canale in uscita. Nessuno dei due tocca l'hub.
//!
//! Il primo messaggio deve essere `streamOpen`; poi `streamOpen`,
//! `commandSubmit` e `commandLookup`. Un frame vuoto, oltre il limite,
//! troncato, un documento che il contratto rifiuta o un messaggio che la
//! conversazione non ammette chiudono la connessione senza risposta. Un frame
//! iniziato deve completarsi entro [`EXCHANGE_TIMEOUT`]; l'attesa del primo
//! byte non ha scadenza, perché una connessione di `watch` resta muta per
//! ore.
//!
//! Una connessione oltre il limite è chiusa in scrittura appena accettata e
//! non viene mai letta: il client legge il fine connessione e nessuna risposta.
//! Il suo socket resta aperto in lettura, senza che nessuno lo legga, per
//! al più [`REFUSED_CAPACITY`] connessioni, così un client che ha già scritto
//! il primo messaggio non trova un socket già chiuso — che gli darebbe un
//! errore di scrittura al posto del fine connessione — e non occupa thread.
//!
//! Chiudere la connessione, da una parte o dall'altra, vuol dire tre cose:
//! `disconnect` sullo stream, chiusura del socket — con `shutdown`, che
//! sveglia l'altro thread anche se attende — e rilascio del canale in uscita.
//! Un client di un altro account o con credenziali illeggibili chiude solo la
//! propria connessione e occupa nessuno slot.

use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;
use std::time::Instant;

use totum_contract::decode;
use totum_contract::message::{Body, ControllerMessage};

use crate::admin::frame::{self, Lead};
use crate::admin::server::require_same_account;
use crate::admin::{AdminError, EXCHANGE_TIMEOUT};
use crate::platform::{self, SharedRoot};

use super::endpoint::Endpoint;
use super::service::{ConnId, Request};
use super::{ACCEPT_BACKOFF, Frame, MAX_CONTROLLER_CONNECTIONS, OUTBOUND_CAPACITY, WRITE_TIMEOUT};

/// Canale verso il thread dell'hub, condiviso fra il listener e i thread che
/// leggono le connessioni. È l'unico modo in cui l'endpoint parla con l'hub.
#[derive(Clone, Debug)]
pub(crate) struct HubHandle(Arc<SyncSender<Request>>);

impl HubHandle {
    pub(crate) fn new(requests: SyncSender<Request>) -> Self {
        Self(Arc::new(requests))
    }

    /// Consegna una richiesta al thread dell'hub, attendendo soltanto che il
    /// canale abbia spazio. Falso se l'hub non c'è più.
    fn send(&self, request: Request) -> bool {
        self.0.send(request).is_ok()
    }
}

/// Endpoint del controller in ascolto.
#[derive(Debug)]
pub(crate) struct Listener {
    endpoint: Endpoint,
}

impl Listener {
    /// Crea e protegge `controller.sock` sotto la radice bloccata.
    pub(crate) fn bind(root: &SharedRoot) -> Result<Self, AdminError> {
        Ok(Self {
            endpoint: Endpoint::bind(root)?,
        })
    }

    /// Percorso nominale dell'endpoint in ascolto.
    pub fn endpoint_path(&self) -> &Path {
        self.endpoint.path()
    }

    /// Accetta e serve connessioni finché il listener è valido.
    ///
    /// Non esiste un'uscita riuscita. Un errore di accettazione non termina il
    /// daemon: è segnalato e seguito da un'attesa, così un errore persistente
    /// non diventa un ciclo attivo. Se il ciclo va in panico, l'endpoint viene
    /// rilasciato con esso — il socket sparisce e i client vedono l'endpoint
    /// assente — e nulla resta in ascolto senza nessuno che lo serve.
    pub(crate) fn serve(self, hub: HubHandle) {
        let panicked = catch_unwind(AssertUnwindSafe(|| self.accept_loop(&hub))).is_err();
        if panicked {
            eprintln!(
                "totum-daemon: il servizio dell'endpoint del controller è terminato per un panico; l'endpoint è stato rimosso"
            );
        }
    }

    fn accept_loop(&self, hub: &HubHandle) {
        let live = Arc::new(AtomicUsize::new(0));
        let mut next = 0_u64;
        // Connessioni rifiutate per il limite: già chiuse in scrittura e
        // mai lette, trattenute per un po' (vedi `dispatch`).
        let mut refused: VecDeque<UnixStream> = VecDeque::new();
        loop {
            match self.endpoint.accept() {
                Ok((stream, _address)) => {
                    next = next.wrapping_add(1);
                    match self.dispatch(stream, ConnId::new(next), hub, &live) {
                        Ok(Some(stream)) => {
                            refused.push_back(stream);
                            while refused.len() > REFUSED_CAPACITY {
                                refused.pop_front();
                            }
                        }
                        Ok(None) => {}
                        Err(error) => {
                            eprintln!(
                                "totum-daemon: connessione del controller non servita: {error}"
                            );
                        }
                    }
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => {
                    eprintln!(
                        "totum-daemon: accettazione sull'endpoint del controller fallita: {error}; nuovo tentativo entro {:?}",
                        ACCEPT_BACKOFF
                    );
                    thread::sleep(ACCEPT_BACKOFF);
                }
            }
        }
    }

    /// Accetta una connessione dello stesso account. `Some(stream)` quando è
    /// stata chiusa per il limite delle connessioni: il socket, già chiuso in
    /// scrittura, va trattenuto per un po' dal chiamante.
    fn dispatch(
        &self,
        stream: UnixStream,
        conn: ConnId,
        hub: &HubHandle,
        live: &Arc<AtomicUsize>,
    ) -> io::Result<Option<UnixStream>> {
        // Un peer di un altro account o con credenziali illeggibili chiude solo
        // la propria connessione e non occupa slot: la radice 0700 rende
        // comunque l'endpoint irraggiungibile dagli altri account.
        if let Err(error) = require_same_account(platform::peer_uid(&stream), platform::euid()) {
            eprintln!("totum-daemon: connessione del controller rifiutata: {error}");
            return Ok(None);
        }
        if live.load(Ordering::Acquire) >= MAX_CONTROLLER_CONNECTIONS {
            // Chiusa subito e senza risposta: il lato in scrittura si chiude
            // qui e il client legge il fine connessione. Il lato in lettura
            // resta aperto, senza che nessuno lo legga, soltanto perché un
            // client che ha già scritto il suo primo messaggio non trovi un
            // socket già chiuso, che gli darebbe un errore di scrittura al
            // posto del fine connessione.
            let _ = stream.shutdown(Shutdown::Write);
            return Ok(Some(stream));
        }
        live.fetch_add(1, Ordering::AcqRel);
        let slot = Arc::new(Slot(Arc::clone(live)));
        let hub = hub.clone();
        thread::Builder::new()
            .name("totum-controller-io".to_owned())
            .spawn(move || connection(stream, conn, hub, slot))
            .map(|_| None)
    }
}

/// Connessioni rifiutate per il limite che il listener trattiene aperte in
/// lettura: oltre questo numero la più vecchia si chiude del tutto.
const REFUSED_CAPACITY: usize = 16;

/// Rilascia lo slot quando l'ultimo dei due thread di servizio termina, anche
/// per panico: ognuno ne tiene una copia finché vive.
struct Slot(Arc<AtomicUsize>);
impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Servizio di una connessione: avvia il thread che scrive e, sul thread
/// corrente, legge. Lo slot resta occupato finché vivono entrambi.
fn connection(stream: UnixStream, conn: ConnId, hub: HubHandle, slot: Arc<Slot>) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let (outbound, inbound) = sync_channel::<Frame>(OUTBOUND_CAPACITY);
    let writer_slot = Arc::clone(&slot);
    let written = thread::Builder::new()
        .name("totum-controller-io".to_owned())
        .spawn(move || {
            let _writer_slot = writer_slot;
            write_loop(&mut writer, &inbound);
        });
    if written.is_err() {
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }
    read_loop(stream, conn, hub, Some(outbound));
}

/// Scrive sulla connessione i frame che l'hub accoda, nell'ordine. Un frame
/// che il client non riceve entro [`WRITE_TIMEOUT`] è un consumatore lento e
/// chiude la connessione. Quando l'hub rilascia il canale, la connessione è
/// chiusa: `shutdown` sveglia anche il thread che legge.
fn write_loop(writer: &mut UnixStream, inbound: &Receiver<Frame>) {
    for frame in inbound {
        let deadline = Instant::now() + WRITE_TIMEOUT;
        if frame::write_document(writer, &frame, deadline).is_err() {
            break;
        }
    }
    let _ = writer.shutdown(Shutdown::Both);
}

/// Legge i frame del client e li passa all'hub, poi chiude la connessione da
/// entrambi i lati e lo dice all'hub.
fn read_loop(
    mut stream: UnixStream,
    conn: ConnId,
    hub: HubHandle,
    mut outbound: Option<SyncSender<Frame>>,
) {
    let mut opened = false;
    loop {
        // Il primo byte non ha scadenza; il frame iniziato sì.
        let lead = match frame::await_first_byte(&mut stream, None) {
            Ok(Lead::Byte(first)) => first,
            Ok(Lead::Closed | Lead::Silent) => break,
            Err(_) => break,
        };
        let document = match frame::read_document_after(
            &mut stream,
            lead,
            Instant::now() + EXCHANGE_TIMEOUT,
        ) {
            Ok(document) => document,
            Err(_) => break,
        };
        let message = match decode(&document) {
            Ok(message) => message,
            Err(_) => break,
        };
        let request = match (opened, message.body) {
            (false, Body::Controller(ControllerMessage::StreamOpen(open))) => {
                // Il canale in uscita passa all'hub con il primo messaggio e
                // qui viene rilasciato: quando l'hub lo rilascia, la
                // connessione si chiude.
                let Some(link) = outbound.take() else {
                    break;
                };
                opened = true;
                Request::Open {
                    conn,
                    link,
                    open,
                    request: message.envelope.message_id,
                }
            }
            (true, Body::Controller(ControllerMessage::StreamOpen(open))) => Request::Stream {
                conn,
                open,
                request: message.envelope.message_id,
            },
            (true, Body::Controller(ControllerMessage::CommandSubmit(submit))) => {
                Request::Submit { conn, submit }
            }
            (true, Body::Controller(ControllerMessage::CommandLookup(lookup))) => {
                Request::Lookup { conn, lookup }
            }
            // Un documento che la conversazione non ammette.
            _ => break,
        };
        if !hub.send(request) {
            break;
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
    let _ = hub.send(Request::Disconnect { conn });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform;
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU32;
    use std::time::Duration;

    const STREAM_OPEN: &[u8] =
        br#"{"surface":"controller","version":{"major":1,"minor":0},"id":"cli.open.1","type":"streamOpen"}"#;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            // Base breve sotto `/tmp`: il percorso di `controller.sock` deve
            // stare entro `sun_path`, che su macOS è di 103 byte.
            let base = PathBuf::from("/tmp/totum-controller-unit");
            std::fs::create_dir_all(&base).expect("directory di prova");
            let path = base.join(format!(
                "{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir(&path).expect("directory di prova");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
                .expect("permessi della directory di prova");
            Scratch(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn skip_if_elevated() -> bool {
        let elevated = platform::is_elevated().expect("rilevamento dell'elevazione");
        if elevated {
            eprintln!("prova saltata: esecuzione elevata");
        }
        elevated
    }

    /// Listener reale su una radice temporanea, servito da un thread con il
    /// canale delle richieste già privo del thread dell'hub: è l'endpoint di
    /// un daemon il cui hub si è bloccato.
    fn listener_without_hub(scratch: &Scratch) -> PathBuf {
        let verified = platform::prepare_root(&scratch.0.join("state")).expect("radice verificata");
        let locked = platform::lock(verified).expect("lock della radice");
        let listener = Listener::bind(&locked.share()).expect("listener");
        let path = listener.endpoint_path().to_path_buf();
        let (sender, receiver) = sync_channel(super::super::REQUEST_BATCH);
        drop(receiver);
        let handle = HubHandle::new(sender);
        thread::spawn(move || listener.serve(handle));
        path
    }

    /// Si collega finché il listener non è in ascolto.
    fn connect(path: &std::path::Path) -> UnixStream {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match UnixStream::connect(path) {
                Ok(stream) => {
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .expect("scadenza");
                    return stream;
                }
                Err(error) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(10));
                    let _ = error;
                }
                Err(error) => panic!("connessione a {}: {error}", path.display()),
            }
        }
    }

    #[test]
    fn without_a_hub_every_connection_is_closed_after_its_first_message() {
        if skip_if_elevated() {
            return;
        }
        let scratch = Scratch::new();
        let path = listener_without_hub(&scratch);
        for _ in 0..3 {
            let mut stream = connect(&path);
            frame::write_document(&mut stream, STREAM_OPEN, Instant::now() + EXCHANGE_TIMEOUT)
                .expect("streamOpen scritto");
            let mut byte = [0u8; 1];
            assert_eq!(
                stream.read(&mut byte).expect("fine connessione"),
                0,
                "senza hub la connessione si chiude dopo il primo messaggio, senza risposta"
            );
        }

        // Un primo messaggio fuori conversazione chiude allo stesso modo.
        let mut stream = connect(&path);
        let other = br#"{"surface":"controller","version":{"major":1,"minor":0},"id":"cli.lookup.1","type":"commandLookup","commandId":"cmd-1"}"#;
        frame::write_document(&mut stream, other, Instant::now() + EXCHANGE_TIMEOUT)
            .expect("scritto");
        let mut byte = [0u8; 1];
        assert_eq!(stream.read(&mut byte).expect("fine connessione"), 0);

        // Oltre il limite la scrittura riesce e segue il fine connessione.
        let held: Vec<UnixStream> = (0..MAX_CONTROLLER_CONNECTIONS)
            .map(|_| {
                let mut stream = connect(&path);
                frame::write_document(&mut stream, STREAM_OPEN, Instant::now() + EXCHANGE_TIMEOUT)
                    .expect("streamOpen scritto");
                stream
            })
            .collect();
        assert_eq!(held.len(), MAX_CONTROLLER_CONNECTIONS);
        let mut extra = connect(&path);
        frame::write_document(&mut extra, STREAM_OPEN, Instant::now() + EXCHANGE_TIMEOUT)
            .expect("il socket oltre il limite accetta la scrittura");
        let mut byte = [0u8; 1];
        assert_eq!(extra.read(&mut byte).expect("fine connessione"), 0);
    }
}
