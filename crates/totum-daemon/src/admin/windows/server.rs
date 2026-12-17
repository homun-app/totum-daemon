//! Listener amministrativo su named pipe: una richiesta e una risposta per
//! connessione, fino a [`MAX_CONNECTIONS`] istanze.
//!
//! Il nome, la DACL e le istanze sono quelli di [`PipeEndpoint`], condiviso dal
//! M3.3 con l'endpoint del controller ([`crate::controller`]); qui sta soltanto
//! ciò che è proprio del canale amministrativo, cioè rispondere a `getStatus`,
//! ai messaggi della finestra di pairing e dell'amministrazione dei controller
//! e a `shutdown`.
//!
//! Il prefisso di lunghezza viene letto prima dell'impersonazione, perché
//! `ImpersonateNamedPipeClient` richiede un messaggio già letto e il corpo non
//! deve essere allocato prima della verifica dell'account. `RevertToSelf` è
//! chiamato in ogni caso. Un client di un altro account, un'impersonazione
//! fallita o un frame malformato chiudono soltanto quella connessione. Se è la
//! revoca a fallire, il thread resta nel contesto del client: l'istanza viene
//! ritirata e il thread termina con quella connessione.
//!
//! Dopo la risposta il worker attende la chiusura del client, al più fino
//! alla scadenza dello scambio, e solo allora scollega l'istanza: la scrittura
//! conclude quando la risposta è nel buffer della pipe e `DisconnectNamedPipe`
//! scarta i dati non letti. Un client che legge la risposta e chiude libera
//! subito l'istanza; uno che non chiude la libera alla scadenza. Altri byte
//! scritti dal client dopo la richiesta sono scartati: la connessione ne
//! serve una sola.
//!
//! Dal D15 (AD-051) il servizio ha un'uscita ordinata ([`Listener::serve`] e
//! [`Listener::stop`]): le istanze in attesa di una connessione sono risvegliate
//! da un evento ([`Wake`]) invece di restare dentro `ConnectNamedPipe`, le
//! connessioni in corso concludono entro il limite dello scambio e i thread
//! delle istanze terminano. Non esiste un residuo: la pipe sparisce con
//! l'ultimo handle.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use totum_contract::{Message, decode, encode};

use crate::admin::status::Status;
use crate::admin::{EXCHANGE_TIMEOUT, EndpointKind, MAX_CONNECTIONS, ResidentHandle};
use crate::identity;
use crate::platform;
use crate::shutdown::Shutdown;

use super::AdminError;
use super::endpoint::PipeEndpoint;
use super::pipe::{Pipe, Wake};
use super::security::authenticate_client;

/// Attesa dopo un errore dell'attesa di connessione, così un errore persistente
/// non diventa un ciclo attivo.
const CONNECT_BACKOFF: Duration = Duration::from_millis(50);

/// Attesa fra due controlli delle connessioni in corso e dei thread delle
/// istanze nell'arresto ordinato.
const RELEASE_POLL: Duration = Duration::from_millis(10);

/// Endpoint in ascolto. Trattiene la prima istanza fino a [`Listener::start`].
#[derive(Debug)]
pub struct Listener {
    endpoint: PipeEndpoint,
    status: Status,
    pairing: ResidentHandle,
    /// Richiesta di smettere di attendere connessioni, condivisa fra le
    /// istanze.
    wake: Wake,
    /// Connessioni servite in questo momento.
    live: Arc<AtomicUsize>,
    /// Thread che servono le istanze: l'arresto ordinato li attende.
    workers: Mutex<Vec<thread::JoinHandle<()>>>,
}

impl Listener {
    /// Crea la prima istanza della pipe derivata dal SID dell'account.
    ///
    /// La radice non è usata: su Windows il nome è globale per account e non
    /// esiste una voce nella radice di stato. Un nome già occupato produce
    /// [`AdminError::PipeOccupied`] senza rimozione né terminazione.
    pub(crate) fn bind(
        _root: &platform::SharedRoot,
        identity: &identity::Identity,
    ) -> Result<Self, AdminError> {
        Self::opened(
            PipeEndpoint::bind(EndpointKind::Admin, MAX_CONNECTIONS)?,
            Status::new(identity),
        )
    }

    /// Come [`Self::bind`], per un nome di pipe scelto dalla prova, con il
    /// limite di istanze indicato.
    ///
    /// Il nome per account è unico nel sistema: una prova che tiene un
    /// listener aperto fino alla fine del processo non può usare il nome vero
    /// senza escludere ogni altra prova dello stesso processo.
    #[cfg(test)]
    pub(super) fn bind_test_name(
        name: &std::ffi::OsStr,
        max_instances: usize,
    ) -> Result<Self, AdminError> {
        Self::opened(
            PipeEndpoint::bind_test_name(name, max_instances)?,
            Status::new(&identity::Identity::initial()),
        )
    }

    fn opened(endpoint: PipeEndpoint, status: Status) -> Result<Self, AdminError> {
        let wake = Wake::new().map_err(|error| AdminError::PipeCreate {
            endpoint: endpoint.path().to_path_buf(),
            detail: format!("evento di risveglio dell'arresto ordinato non creato: {error}"),
        })?;
        Ok(Self {
            endpoint,
            status,
            pairing: ResidentHandle::default(),
            wake,
            live: Arc::new(AtomicUsize::new(0)),
            workers: Mutex::new(Vec::new()),
        })
    }

    /// Finestra di pairing e richiesta di arresto del processo residente
    /// (D12 P6, D15); il binario o il thread dell'hub li collega all'avvio.
    pub(crate) fn pairing(&self) -> &ResidentHandle {
        &self.pairing
    }

    /// Nome della pipe in ascolto.
    pub fn endpoint_path(&self) -> &Path {
        self.endpoint.path()
    }

    /// Stato riportato ai client.
    pub fn status(&self) -> &Status {
        &self.status
    }

    /// Cella del riepilogo dell'hub residente, che lo stato riporta (M2.3).
    pub fn summary(&self) -> crate::resident::SummaryCell {
        self.status.summary()
    }

    /// Limite effettivo di connessioni servite contemporaneamente.
    pub fn max_connections(&self) -> usize {
        MAX_CONNECTIONS
    }

    /// Serve connessioni finché non è richiesto l'arresto ordinato (D15).
    ///
    /// Avvia le istanze ([`Self::start`]) e attende la richiesta di arresto;
    /// al ritorno le istanze in attesa vanno fermate con [`Self::stop`], che il
    /// chiamante esegue. Un errore di creazione di un'istanza o di avvio di un
    /// thread è restituito al chiamante, che non dichiara più una prontezza
    /// valida.
    pub fn serve(&self, shutdown: &Shutdown) -> Result<(), AdminError> {
        self.start()?;
        shutdown.wait();
        Ok(())
    }

    /// Avvia i thread che servono le istanze del nome: è il servizio del
    /// canale, senza l'attesa che trattiene il chiamante.
    ///
    /// I thread possiedono le istanze: le prove avviano così il servizio vero e
    /// lo interrogano dallo stesso processo, senza mai fermarlo.
    pub(super) fn start(&self) -> Result<(), AdminError> {
        let sid = self.endpoint.sid().to_owned();
        let status = self.status.clone();
        let pairing = self.pairing.clone();
        let mut workers = Vec::new();
        for pipe in self.endpoint.instances()? {
            let sid = sid.clone();
            let status = status.clone();
            let pairing = pairing.clone();
            let wake = self.wake.clone();
            let live = Arc::clone(&self.live);
            workers.push(
                thread::Builder::new()
                    .name("totum-admin".to_owned())
                    .spawn(move || worker(pipe, sid, status, pairing, wake, live))
                    .map_err(|error| AdminError::ThreadUnavailable {
                        detail: error.to_string(),
                    })?,
            );
        }
        // Tutte le istanze sono servite: da qui l'arresto ordinato può
        // attendere i loro thread.
        self.workers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(workers);
        Ok(())
    }

    /// Connessioni amministrative servite in questo momento.
    pub fn in_flight(&self) -> usize {
        self.live.load(Ordering::Acquire)
    }

    /// Attende che le connessioni in corso concludano, al più fino a
    /// `deadline`; vero se non ne resta nessuna.
    pub fn wait_idle(&self, deadline: Instant) -> bool {
        while self.in_flight() != 0 {
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(RELEASE_POLL);
        }
        true
    }

    /// Arresto ordinato (D15): la pipe smette di accettare e sparisce.
    ///
    /// Le istanze in attesa di una connessione sono risvegliate e terminano,
    /// quindi nessuna connessione nuova è più accettata; le connessioni in
    /// corso concludono nei loro thread entro il limite dello scambio, e comunque
    /// entro la scadenza complessiva; infine i thread delle istanze sono
    /// attesi fino alla scadenza. Il nome della pipe sparisce con l'ultimo
    /// handle: non esiste alcuna voce da rimuovere. Restituisce quante
    /// connessioni o istanze non hanno fatto in tempo a concludere.
    pub fn stop(&mut self, deadline: Instant) -> Result<usize, AdminError> {
        self.wake.signal().map_err(|error| AdminError::Transport {
            detail: format!("risveglio delle istanze della pipe fallito: {error}"),
        })?;
        let exchange = (Instant::now() + EXCHANGE_TIMEOUT).min(deadline);
        let idle = self.wait_idle(exchange);
        let mut left = if idle { 0 } else { self.in_flight() };
        let workers =
            std::mem::take(&mut *self.workers.lock().unwrap_or_else(PoisonError::into_inner));
        for worker in workers {
            while !worker.is_finished() && Instant::now() < deadline {
                thread::sleep(RELEASE_POLL);
            }
            // Un thread che non ha fatto in tempo resta staccato e termina con
            // il processo: la scadenza complessiva decide dell'uscita.
            if worker.is_finished() {
                let _ = worker.join();
            } else {
                left += 1;
            }
        }
        Ok(left)
    }
}

/// Ciclo di una singola istanza: attende, serve e si riconnette, finché la
/// richiesta di arresto (D15) non la fa terminare.
fn worker(
    pipe: Pipe,
    sid: String,
    status: Status,
    pairing: ResidentHandle,
    wake: Wake,
    live: Arc<AtomicUsize>,
) {
    loop {
        let connected = match pipe.connect_or_stop(Some(&wake)) {
            Ok(connected) => connected,
            Err(error) => {
                eprintln!("totum-daemon: attesa di connessione amministrativa fallita: {error}");
                pipe.disconnect();
                thread::sleep(CONNECT_BACKOFF);
                continue;
            }
        };
        // L'arresto ordinato ha risvegliato l'istanza: l'handle si chiude con
        // il thread e, con l'ultimo, sparisce il nome della pipe.
        if !connected {
            return;
        }
        live.fetch_add(1, Ordering::AcqRel);
        let _slot = Slot(Arc::clone(&live));
        handle(&pipe, &sid, &status, &pairing);
        drop(_slot);
        pipe.disconnect();
        // Un'istanza ritirata non serve altre connessioni: il thread termina,
        // e con lui l'impersonazione che non è stato possibile revocare.
        if pipe.is_retired() {
            return;
        }
    }
}

/// Rilascia lo slot quando il thread di servizio termina, anche per panico.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn handle(pipe: &Pipe, sid: &str, status: &Status, pairing: &ResidentHandle) {
    let deadline = Instant::now() + crate::admin::EXCHANGE_TIMEOUT;
    let Ok(length) = super::frame::read_header(pipe, deadline) else {
        return;
    };
    if let Err(error) = authenticate_client(pipe, sid) {
        eprintln!("totum-daemon: connessione amministrativa rifiutata: {error}");
        return;
    }
    let Ok(document) = super::frame::read_body(pipe, length, deadline) else {
        return;
    };
    let Ok(request) = decode(&document) else {
        return;
    };
    let Message { envelope, body } = request;
    let Some(response) = crate::admin::respond(status, pairing, envelope, body) else {
        return;
    };
    let Ok(text) = encode(&response) else {
        return;
    };
    if super::frame::write_document(pipe, text.as_bytes(), deadline).is_err() {
        return;
    }
    // La risposta è nel buffer della pipe e il ciclo, al ritorno, scollega
    // l'istanza: `DisconnectNamedPipe` scarta ciò che il client non ha letto.
    // Si attende che chiuda, al più fino alla scadenza dello scambio.
    let _ = super::frame::await_departure(pipe, deadline);
    // Gli altri byte del client, qui, sono scartati: la connessione serve una
    // sola richiesta.
}
