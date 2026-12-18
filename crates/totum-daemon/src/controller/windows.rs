//! Listener dell'endpoint del controller su named pipe (M3.3, AD-033).
//!
//! Il listener possiede il nome `\\.\pipe\totum-controller-<SID>` e serve ogni
//! connessione con il servizio di [`super::connection`], lo stesso del socket
//! di dominio Unix di M3.2: qui sta soltanto ciò che è proprio della pipe.
//!
//! - **Nome e sicurezza.** Sono quelli di [`PipeEndpoint`] per la tipologia del
//!   controller, condivisi con il backend del canale amministrativo (AD-024):
//!   nome derivato dal SID del token, DACL esplicita e protetta su ogni
//!   istanza, prima istanza esclusiva. Un nome già occupato è un avvio
//!   rifiutato, senza rimozione.
//! - **Limite.** Il nome ammette al più [`MAX_CONTROLLER_CONNECTIONS`] istanze,
//!   una per connessione in corso. Un client che le trova tutte connette vede la
//!   pipe occupata: è così che il limite è imposto, senza rifiuti applicativi, e
//!   nessun client oltre il limite è servito. Quando una connessione chiude la
//!   sua istanza si scollega e torna ad attendere.
//! - **Autenticazione.** L'account del client è verificato con
//!   l'impersonazione della pipe dopo il prefisso del primo frame, come nel
//!   canale amministrativo; una verifica fallita chiude la connessione senza
//!   risposta. Se è la revoca dell'impersonazione a fallire, il thread resterebbe
//!   nel contesto del client: l'istanza viene ritirata e il thread termina con
//!   quella connessione.
//! - **Lettura e scrittura concorrenti.** L'istanza è un handle sovrapposto
//!   condiviso dal thread che legge e da quello che scrive, così il battito e le
//!   consegne partono mentre la lettura attende senza scadenza: la chiusura di
//!   un thread annulla con `CancelIoEx` l'operazione in attesa dell'altro.
//! - **Riuso dell'istanza.** Il thread dell'istanza la scollega soltanto quando
//!   anche il thread che scrive è terminato: nessun frame di una connessione
//!   può così raggiungere la connessione seguente della stessa istanza.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use crate::admin::pipe::{Pipe, Wake};
use crate::admin::{AdminError, EndpointKind, PipeEndpoint, authenticate_client};
use crate::platform::SharedRoot;

use super::MAX_CONTROLLER_CONNECTIONS;
use super::connection::{HubHandle, serve};
use super::service::ConnId;
use super::transport::Link;

/// Attesa dopo un errore dell'attesa di connessione, così un errore persistente
/// non diventa un ciclo attivo: la stessa della pipe amministrativa.
const CONNECT_BACKOFF: Duration = Duration::from_millis(50);

/// Endpoint del controller in ascolto.
#[derive(Debug)]
pub(crate) struct Listener {
    endpoint: PipeEndpoint,
    /// Prossimo identificativo di connessione: mai riusato nel processo.
    next: Arc<AtomicU64>,
}

impl Listener {
    /// Apre il nome della pipe del controller creandone la prima istanza,
    /// esclusiva.
    ///
    /// La radice non è usata: su Windows il nome è globale per account e non
    /// esiste una voce nella radice di stato. Un nome già occupato produce
    /// [`AdminError::PipeOccupied`] senza rimozione né terminazione.
    pub(crate) fn bind(_root: &SharedRoot) -> Result<Self, AdminError> {
        Ok(Self {
            endpoint: PipeEndpoint::bind(EndpointKind::Controller, MAX_CONTROLLER_CONNECTIONS)?,
            next: Arc::new(AtomicU64::new(0)),
        })
    }

    /// Come [`Self::bind`], per un nome di pipe scelto dalla prova: il nome
    /// per account è unico nel sistema e un listener vive quanto il processo.
    #[cfg(test)]
    pub(crate) fn bind_test_name(name: &std::ffi::OsStr) -> Result<Self, AdminError> {
        Ok(Self {
            endpoint: PipeEndpoint::bind_test_name(name, MAX_CONTROLLER_CONNECTIONS)?,
            next: Arc::new(AtomicU64::new(0)),
        })
    }

    /// Nome completo della pipe in ascolto.
    pub fn endpoint_path(&self) -> &Path {
        self.endpoint.path()
    }

    /// Avvia le istanze e serve connessioni finché il processo vive.
    ///
    /// Senza risveglio dell'arresto ordinato non esiste un'uscita: è la forma
    /// delle prove. Il processo residente usa [`Self::start_until`].
    #[cfg(test)]
    pub(crate) fn start(self, hub: HubHandle) -> Result<thread::JoinHandle<()>, AdminError> {
        self.start_until(hub, None)
    }

    /// Avvia le istanze e serve connessioni finché il processo vive, con
    /// l'evento di risveglio dell'arresto ordinato (D15).
    ///
    /// Le istanze mancanti sono create adesso, con la stessa DACL: un errore
    /// qui è un avvio non riuscito, prima della prontezza. Il thread restituito
    /// trattiene i thread delle istanze — e con essi il nome della pipe — e
    /// termina soltanto quando sono terminati tutti. Quando il risveglio è
    /// segnalato, ogni istanza che attende una connessione termina, quelle che
    /// stanno servendo concludono la connessione e non ne servono altre, e il
    /// thread restituito termina con l'ultimo di loro: il nome della pipe
    /// sparisce con l'ultimo handle. Senza risveglio non esiste un'uscita.
    pub(crate) fn start_until(
        self,
        hub: HubHandle,
        wake: Option<Wake>,
    ) -> Result<thread::JoinHandle<()>, AdminError> {
        let sid = self.endpoint.sid().to_owned();
        let mut workers = Vec::new();
        for pipe in self.endpoint.instances()? {
            let pipe = Arc::new(pipe);
            let hub = hub.clone();
            let sid = sid.clone();
            let next = Arc::clone(&self.next);
            let wake = wake.clone();
            workers.push(
                thread::Builder::new()
                    .name("totum-controller-io".to_owned())
                    .spawn(move || instance(pipe, sid, hub, next, wake))
                    .map_err(|error| AdminError::ThreadUnavailable {
                        detail: error.to_string(),
                    })?,
            );
        }
        thread::Builder::new()
            .name("totum-controller".to_owned())
            .spawn(move || {
                for worker in workers {
                    let _ = worker.join();
                }
            })
            .map_err(|error| AdminError::ThreadUnavailable {
                detail: error.to_string(),
            })
    }
}

/// Ciclo di una singola istanza: attende una connessione, la serve, si
/// scollega e torna ad attendere, finché la richiesta di arresto ordinato
/// (D15) non la fa terminare.
fn instance(
    pipe: Arc<Pipe>,
    sid: String,
    hub: HubHandle,
    next: Arc<AtomicU64>,
    wake: Option<Wake>,
) {
    loop {
        let connected = match &wake {
            Some(wake) => pipe.connect_or_stop(Some(wake)),
            None => pipe.connect().map(|()| true),
        };
        match connected {
            Ok(true) => {}
            // Arresto ordinato: l'istanza si chiude con il thread.
            Ok(false) => return,
            Err(error) => {
                eprintln!("totum-daemon: attesa di connessione del controller fallita: {error}");
                pipe.disconnect();
                thread::sleep(CONNECT_BACKOFF);
                continue;
            }
        }
        let conn = ConnId::new(next.fetch_add(1, Ordering::Relaxed).wrapping_add(1));
        let link: Link = pipe.clone();
        let peer = Arc::clone(&pipe);
        let expected = sid.clone();
        let verify = Box::new(move || authenticate_client(&peer, &expected));
        if let Some(writer) = serve(link, conn, hub.clone(), Arc::new(()), verify) {
            // La connessione è chiusa e la lettura è finita: prima di
            // scollegare l'istanza si attende che anche chi scrive abbia
            // rilasciato l'handle, altrimenti un frame già in coda potrebbe
            // raggiungere il client della connessione successiva.
            let _ = writer.join();
        }
        pipe.reopen();
        pipe.disconnect();
        // Un'istanza ritirata non serve altre connessioni: il thread termina,
        // e con lui l'impersonazione che non è stato possibile revocare.
        if pipe.is_retired() {
            return;
        }
    }
}

#[cfg(test)]
mod tests;
