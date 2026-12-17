//! Listener dell'endpoint del controller su socket di dominio Unix (M3.2,
//! AD-032).
//!
//! Il listener accetta connessioni sul socket `controller.sock` e affida ogni
//! connessione al servizio di [`super::connection`], che è lo stesso della
//! named pipe di Windows (M3.3): qui sta soltanto ciò che è proprio del socket,
//! cioè l'accettazione, la verifica dell'UID del peer e il limite delle
//! connessioni. Ogni connessione ha due thread che non toccano l'hub.
//!
//! Il primo messaggio deve essere `streamOpen`; poi `streamOpen`,
//! `commandSubmit` e `commandLookup`. Un frame vuoto, oltre il limite,
//! troncato, un documento che il contratto rifiuta o un messaggio che la
//! conversazione non ammette chiudono la connessione senza risposta. Un frame
//! iniziato deve completarsi entro
//! [`EXCHANGE_TIMEOUT`](crate::admin::EXCHANGE_TIMEOUT); l'attesa del primo
//! byte non ha scadenza, perché una connessione di `watch` resta muta per
//! ore.
//!
//! Al più [`MAX_CONTROLLER_CONNECTIONS`] connessioni sono servite
//! contemporaneamente. Una connessione oltre il limite è chiusa in scrittura
//! appena accettata e non viene mai letta: il client legge il fine connessione
//! e nessuna risposta. Il suo socket resta aperto in lettura, senza che nessuno
//! lo legga, per al più [`REFUSED_CAPACITY`] connessioni, così un client che ha
//! già scritto il primo messaggio non trova un socket già chiuso — che gli
//! darebbe un errore di scrittura al posto del fine connessione — e non occupa
//! thread.
//!
//! Un client di un altro account o con credenziali illeggibili chiude solo la
//! propria connessione e occupa nessuno slot: la radice 0700 rende comunque
//! l'endpoint irraggiungibile dagli altri account, e l'UID del peer è verificato
//! qui, all'accettazione, prima che la connessione occupi uno slot.

use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use crate::admin::AdminError;
use crate::admin::is_foreign_entry;
use crate::admin::server::require_same_account;
use crate::platform::{self, SharedRoot};
use crate::shutdown::Shutdown as ShutdownSignal;

use super::connection::{Held, HubHandle, serve};
use super::endpoint::Endpoint;
use super::service::ConnId;
use super::transport::UnixIo;
use super::{ACCEPT_BACKOFF, MAX_CONTROLLER_CONNECTIONS};

/// Attesa del ciclo di accettazione quando nessuna connessione è in arrivo
/// (D15): la richiesta di arresto la interrompe subito.
const ACCEPT_POLL: Duration = Duration::from_millis(50);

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

    /// Accetta e serve connessioni finché l'endpoint è valido.
    ///
    /// Senza richiesta di arresto non esiste un'uscita: è la forma delle prove
    /// e di chi serve l'endpoint senza arresto ordinato. Il processo residente
    /// usa [`Self::serve_until`].
    #[cfg(test)]
    pub(crate) fn serve(self, hub: HubHandle) {
        self.serve_until(hub, &ShutdownSignal::new());
    }

    /// Accetta e serve connessioni finché l'endpoint è valido o finché non è
    /// richiesto l'arresto ordinato (D15).
    ///
    /// Un errore di accettazione non termina il daemon: è segnalato e seguito
    /// da un'attesa, così un errore persistente non diventa un ciclo attivo.
    /// Se il ciclo va in panico, l'endpoint viene rilasciato con esso — il
    /// socket sparisce e i client vedono l'endpoint assente — e nulla resta in
    /// ascolto senza nessuno che lo serve. Alla richiesta di arresto il ciclo
    /// esce senza più accettare, le connessioni già accettate si chiudono con
    /// l'uscita dell'hub e le voci dell'endpoint sono rimosse con il ricontrollo
    /// dell'identità: una voce che non è più quella creata da questo processo
    /// resta al suo posto ed è una diagnosi, ogni altro errore è un passo
    /// dell'arresto fallito.
    pub(crate) fn serve_until(self, hub: HubHandle, shutdown: &ShutdownSignal) {
        let mut endpoint = self;
        let panicked =
            catch_unwind(AssertUnwindSafe(|| endpoint.accept_loop(&hub, shutdown))).is_err();
        if panicked {
            eprintln!(
                "totum-daemon: il servizio dell'endpoint del controller è terminato per un panico; l'endpoint è stato rimosso"
            );
        }
        if let Err(error) = endpoint.endpoint.remove() {
            if shutdown.is_requested() && !is_foreign_entry(&error) {
                shutdown.fail("endpoint del controller", error);
            } else {
                eprintln!("totum-daemon: endpoint del controller non rilasciato: {error}");
            }
        }
    }

    fn accept_loop(&self, hub: &HubHandle, shutdown: &ShutdownSignal) {
        // Il listener non bloccante è ciò che fa uscire il ciclo sulla
        // richiesta di arresto; se non si imposta, il ciclo resta bloccante e
        // riprende a ogni connessione.
        if let Err(error) = self.endpoint.set_nonblocking(true) {
            eprintln!(
                "totum-daemon: endpoint del controller non impostabile in modalità non bloccante: {error}"
            );
        }
        let live = Arc::new(AtomicUsize::new(0));
        let mut next = 0_u64;
        // Connessioni rifiutate per il limite: già chiuse in scrittura e
        // mai lette, trattenute per un po' (vedi `dispatch`).
        let mut refused: VecDeque<UnixStream> = VecDeque::new();
        while !shutdown.is_requested() {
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
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    shutdown.wait_timeout(ACCEPT_POLL);
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => {
                    eprintln!(
                        "totum-daemon: accettazione sull'endpoint del controller fallita: {error}; nuovo tentativo entro {:?}",
                        ACCEPT_BACKOFF
                    );
                    shutdown.wait_timeout(ACCEPT_BACKOFF);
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
        // Il listener è non bloccante e su BSD e macOS lo stato del listener
        // è ereditato dal socket accettato: la connessione torna bloccante,
        // perché il suo servizio attende il primo messaggio senza scadenza.
        if let Err(error) = stream.set_nonblocking(false) {
            eprintln!("totum-daemon: connessione del controller chiusa: {error}");
            return Ok(None);
        }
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
        // Lo slot passa a `serve`: lo tiene il thread che legge e, in copia,
        // quello che scrive, ed è libero soltanto quando entrambi sono
        // terminati — anche se il thread che legge esce per primo, perché il
        // client ha chiuso, mentre quello che scrive attende ancora l'hub.
        let slot: Held = Arc::new(Slot(Arc::clone(live)));
        // Senza il secondo descrittore del socket la connessione non ha chi
        // scriva: si chiude, e lo slot torna con il guard.
        let Ok(link) = UnixIo::pair(stream) else {
            return Ok(None);
        };
        let link = Arc::new(link);
        let hub = hub.clone();
        thread::Builder::new()
            .name("totum-controller-io".to_owned())
            .spawn(move || {
                let peer = Arc::clone(&link);
                let _ = serve(link, conn, hub, slot, Box::new(move || peer.verify_peer()));
            })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin::{EXCHANGE_TIMEOUT, frame};
    use crate::controller::service::Request;
    use crate::platform;
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU32;
    use std::sync::mpsc::{RecvTimeoutError, sync_channel};
    use std::time::Duration;
    use std::time::Instant;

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

    /// Lo slot di una connessione resta occupato finché vive anche uno solo dei
    /// suoi due thread. Il client chiude e il thread che legge termina, ma
    /// quello che scrive attende ancora l'hub: qui l'hub è la prova, che riceve
    /// le richieste senza servirle e trattiene il canale in uscita della prima
    /// connessione.
    #[test]
    fn a_slot_is_held_while_either_thread_of_the_connection_is_alive() {
        if skip_if_elevated() {
            return;
        }
        let scratch = Scratch::new();
        let verified = platform::prepare_root(&scratch.0.join("state")).expect("radice verificata");
        let locked = platform::lock(verified).expect("lock della radice");
        let listener = Listener::bind(&locked.share()).expect("listener");
        let path = listener.endpoint_path().to_path_buf();
        let (sender, receiver) = sync_channel(super::super::REQUEST_BATCH);
        thread::spawn(move || listener.serve(HubHandle::new(sender)));
        let patience = Duration::from_secs(5);

        // La prima connessione apre lo stream: l'hub riceve l'apertura e qui
        // la prova ne trattiene il canale in uscita, così il thread che scrive
        // non termina.
        let mut first = connect(&path);
        frame::write_document(&mut first, STREAM_OPEN, Instant::now() + EXCHANGE_TIMEOUT)
            .expect("streamOpen scritto");
        let Request::Open { link: held, .. } = receiver
            .recv_timeout(patience)
            .expect("l'apertura arriva all'hub")
        else {
            panic!("attesa una richiesta di apertura");
        };

        // Il client chiude: il thread che legge termina e lo dice all'hub;
        // quello che scrive resta, perché il canale in uscita è ancora trattenuto.
        drop(first);
        assert!(
            matches!(
                receiver
                    .recv_timeout(patience)
                    .expect("la chiusura arriva all'hub"),
                Request::Disconnect { .. }
            ),
            "il thread che legge conclude con la disconnessione"
        );
        // Il thread esce subito dopo averlo detto all'hub.
        thread::sleep(Duration::from_millis(100));

        // Gli altri tre slot: tre connessioni i cui client restano aperti e i
        // cui canali in uscita restano qui, così restano vivi entrambi i
        // thread di ognuna.
        let mut clients = Vec::new();
        let mut links = Vec::new();
        for _ in 1..MAX_CONTROLLER_CONNECTIONS {
            let mut stream = connect(&path);
            frame::write_document(&mut stream, STREAM_OPEN, Instant::now() + EXCHANGE_TIMEOUT)
                .expect("streamOpen scritto");
            let Request::Open { link, .. } = receiver
                .recv_timeout(patience)
                .expect("l'apertura arriva all'hub")
            else {
                panic!("attesa una richiesta di apertura");
            };
            links.push(link);
            clients.push(stream);
        }

        // Gli slot sono quattro e uno è ancora della prima connessione: la
        // quinta è chiusa in scrittura e mai letta.
        let mut extra = connect(&path);
        frame::write_document(&mut extra, STREAM_OPEN, Instant::now() + EXCHANGE_TIMEOUT)
            .expect("il socket oltre il limite accetta la scrittura");
        let mut byte = [0u8; 1];
        assert_eq!(
            extra.read(&mut byte).expect("fine connessione"),
            0,
            "lo slot della prima connessione è ancora occupato dal thread che scrive"
        );

        // L'hub rilascia il canale della prima connessione: il thread che
        // scrive termina e lo slot torna libero. Una connessione è servita
        // quando la sua apertura arriva all'hub; prima di allora è rifiutata.
        drop(held);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let mut again = connect(&path);
            frame::write_document(&mut again, STREAM_OPEN, Instant::now() + EXCHANGE_TIMEOUT)
                .expect("streamOpen scritto");
            match receiver.recv_timeout(Duration::from_millis(500)) {
                Ok(Request::Open { link, .. }) => {
                    drop(link);
                    drop(again);
                    break;
                }
                // La chiusura di una connessione di prova non è un'apertura.
                Ok(Request::Disconnect { .. }) => {}
                Ok(other) => panic!("richiesta inattesa: {other:?}"),
                // Nessuna richiesta entro mezzo secondo: la connessione è
                // rifiutata, oppure la sua apertura è in ritardo e arriverà a
                // un giro successivo.
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => panic!("il canale dell'hub si è chiuso"),
            }
            drop(again);
            assert!(
                Instant::now() < deadline,
                "lo slot non torna libero dopo la fine del thread che scrive"
            );
        }
        drop(clients);
        drop(links);
        drop(extra);
    }
}
