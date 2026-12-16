//! Listener amministrativo su named pipe: una richiesta e una risposta per
//! connessione, fino a [`MAX_CONNECTIONS`] istanze.
//!
//! Il nome, la DACL e le istanze sono quelli di [`PipeEndpoint`], condiviso dal
//! M3.3 con l'endpoint del controller ([`crate::controller`]); qui sta soltanto
//! ciò che è proprio del canale amministrativo, cioè rispondere a `getStatus`.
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

use std::convert::Infallible;
#[cfg(test)]
use std::ffi::OsStr;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use totum_contract::{Message, decode, encode};

use crate::admin::status::Status;
use crate::admin::{EndpointKind, MAX_CONNECTIONS, ResidentHandle};
use crate::identity;
use crate::platform;

use super::AdminError;
use super::endpoint::PipeEndpoint;
use super::pipe::Pipe;
use super::security::authenticate_client;

/// Endpoint in ascolto. Trattiene la prima istanza fino a [`Self::serve`].
#[derive(Debug)]
pub struct Listener {
    endpoint: PipeEndpoint,
    status: Status,
    pairing: ResidentHandle,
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
        Ok(Self {
            endpoint: PipeEndpoint::bind(EndpointKind::Admin, MAX_CONNECTIONS)?,
            status: Status::new(identity),
            pairing: ResidentHandle::default(),
        })
    }

    /// Finestra di pairing del processo residente (D12 P6); il thread
    /// dell'hub vi collega il servizio all'avvio.
    pub(crate) fn pairing(&self) -> &ResidentHandle {
        &self.pairing
    }

    /// Come [`Self::bind`], per un nome di pipe scelto dalla prova, con il
    /// limite di istanze indicato.
    ///
    /// Il nome per account è unico nel sistema: una prova che tiene un
    /// listener aperto fino alla fine del processo non può usare il nome vero
    /// senza escludere ogni altra prova dello stesso processo.
    #[cfg(test)]
    pub(super) fn bind_test_name(name: &OsStr, max_instances: usize) -> Result<Self, AdminError> {
        Ok(Self {
            endpoint: PipeEndpoint::bind_test_name(name, max_instances)?,
            status: Status::new(&identity::Identity::initial()),
            pairing: ResidentHandle::default(),
        })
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

    /// Avvia le istanze e serve connessioni finché il processo vive.
    ///
    /// Non esiste un'uscita riuscita: la funzione diverge. Un errore di
    /// creazione di un'istanza o di avvio di un thread è restituito al
    /// chiamante, che non dichiara più una prontezza valida.
    pub fn serve(&self) -> Result<Infallible, AdminError> {
        self.start()?;
        loop {
            thread::park();
        }
    }

    /// Avvia i thread che servono le istanze del nome: è il servizio del
    /// canale, senza il ciclo che trattiene il chiamante.
    ///
    /// I thread possiedono le istanze e non dipendono dal listener, che può
    /// uscire di ambito: le prove avviano così il servizio vero e lo
    /// interrogano dallo stesso processo.
    pub(super) fn start(&self) -> Result<(), AdminError> {
        let sid = self.endpoint.sid().to_owned();
        let status = self.status.clone();
        let pairing = self.pairing.clone();
        for pipe in self.endpoint.instances()? {
            let sid = sid.clone();
            let status = status.clone();
            let pairing = pairing.clone();
            thread::Builder::new()
                .name("totum-admin".to_owned())
                .spawn(move || worker(pipe, sid, status, pairing))
                .map_err(|error| AdminError::ThreadUnavailable {
                    detail: error.to_string(),
                })?;
        }
        Ok(())
    }
}

/// Ciclo di una singola istanza: attende, serve e si riconnette.
fn worker(pipe: Pipe, sid: String, status: Status, pairing: ResidentHandle) {
    loop {
        if let Err(error) = pipe.connect() {
            eprintln!("totum-daemon: attesa di connessione amministrativa fallita: {error}");
            pipe.disconnect();
            thread::sleep(Duration::from_millis(50));
            continue;
        }
        handle(&pipe, &sid, &status, &pairing);
        pipe.disconnect();
        // Un'istanza ritirata non serve altre connessioni: il thread termina,
        // e con lui l'impersonazione che non è stato possibile revocare.
        if pipe.is_retired() {
            return;
        }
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
