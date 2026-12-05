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

use std::convert::Infallible;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use totum_contract::{AdminMessage, Body, Message, decode, encode};

use crate::admin::status::Status;
use crate::admin::{EndpointKind, MAX_CONNECTIONS};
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
        let sid = self.endpoint.sid().to_owned();
        let status = self.status.clone();
        for pipe in self.endpoint.instances()? {
            let sid = sid.clone();
            let status = status.clone();
            thread::Builder::new()
                .name("totum-admin".to_owned())
                .spawn(move || worker(pipe, sid, status))
                .map_err(|error| AdminError::ThreadUnavailable {
                    detail: error.to_string(),
                })?;
        }
        loop {
            thread::park();
        }
    }
}

/// Ciclo di una singola istanza: attende, serve e si riconnette.
fn worker(pipe: Pipe, sid: String, status: Status) {
    loop {
        if let Err(error) = pipe.connect() {
            eprintln!("totum-daemon: attesa di connessione amministrativa fallita: {error}");
            pipe.disconnect();
            thread::sleep(Duration::from_millis(50));
            continue;
        }
        handle(&pipe, &sid, &status);
        pipe.disconnect();
        // Un'istanza ritirata non serve altre connessioni: il thread termina,
        // e con lui l'impersonazione che non è stato possibile revocare.
        if pipe.is_retired() {
            return;
        }
    }
}

fn handle(pipe: &Pipe, sid: &str, status: &Status) {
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
    let Body::Admin(AdminMessage::GetStatus(_)) = body else {
        return;
    };
    let Ok(response) = status.report(&envelope) else {
        return;
    };
    let Ok(text) = encode(&response) else {
        return;
    };
    let _ = super::frame::write_document(pipe, text.as_bytes(), deadline);
}
