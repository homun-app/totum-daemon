//! Listener amministrativo: connessioni brevi, una richiesta e una risposta.
//!
//! Il listener accetta soltanto sulla superficie A e soltanto `getStatus`.
//! Ogni connessione ha una scadenza complessiva di [`EXCHANGE_TIMEOUT`] e un
//! thread proprio, entro il limite di [`MAX_CONNECTIONS`] connessioni servite
//! contemporaneamente: un client lento o malformato occupa un solo slot e non
//! impedisce agli altri di ricevere una risposta. Un client di un altro
//! account viene chiuso prima di leggere il frame.
//!
//! Una richiesta non valida — frame vuoto, oltre il limite, troncato, JSON non
//! valido, superficie o tipo diversi o versione incompatibile — chiude la
//! connessione senza risposta di successo; il listener resta in servizio.

use std::convert::Infallible;
use std::io::ErrorKind;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Instant;

use totum_contract::{
    ADMIN_SURFACE_VERSION, AdminMessage, Body, CorrelationId, Envelope, IdentityState, Message,
    MessageType, StatusReport, decode, encode,
};

use crate::identity;
use crate::platform;

use super::endpoint::Bound;
use super::error::AdminError;
use super::{EXCHANGE_TIMEOUT, MAX_CONNECTIONS};

/// Versione del daemon e stato dell'identità riportati ai client.
#[derive(Clone, Debug)]
pub struct Status {
    hub_version: &'static str,
    identity: IdentityState,
}

impl Status {
    /// Stato reale del processo, senza impronte inventate.
    pub fn new(identity: &identity::Identity) -> Self {
        let identity = match identity.state() {
            identity::State::NotInitialized => IdentityState::NotInitialized,
        };
        Self {
            hub_version: env!("CARGO_PKG_VERSION"),
            identity,
        }
    }

    /// Versione del daemon riportata.
    pub fn hub_version(&self) -> &'static str {
        self.hub_version
    }

    /// Risposta a `getStatus`, con la correlazione della richiesta.
    pub(super) fn report(&self, request: &Envelope) -> Result<Message, AdminError> {
        let correlation = CorrelationId::new(request.message_id.as_str()).map_err(|error| {
            AdminError::UnexpectedResponse {
                detail: error.to_string(),
            }
        })?;
        let mut envelope = Envelope::new(
            request.surface,
            ADMIN_SURFACE_VERSION,
            request.message_id.clone(),
            MessageType::StatusReport,
        );
        envelope.correlation_id = Some(correlation);
        Ok(Message {
            envelope,
            body: Body::Admin(AdminMessage::StatusReport(StatusReport {
                hub_version: self.hub_version.to_owned(),
                identity: self.identity.clone(),
            })),
        })
    }
}

/// Endpoint in ascolto con il conteggio delle connessioni servite.
#[derive(Debug)]
pub struct Listener {
    bound: Bound,
    live: Arc<AtomicUsize>,
    status: Status,
}

impl Listener {
    /// Crea e protegge l'endpoint sotto la radice bloccata.
    pub(crate) fn bind(
        root: &platform::SharedRoot,
        identity: &identity::Identity,
    ) -> Result<Self, AdminError> {
        Ok(Self {
            bound: Bound::bind(root)?,
            live: Arc::new(AtomicUsize::new(0)),
            status: Status::new(identity),
        })
    }

    /// Percorso nominale dell'endpoint in ascolto.
    pub fn endpoint_path(&self) -> &Path {
        self.bound.path()
    }

    /// Stato riportato ai client.
    pub fn status(&self) -> &Status {
        &self.status
    }

    /// Limite effettivo di connessioni servite contemporaneamente.
    pub fn max_connections(&self) -> usize {
        MAX_CONNECTIONS
    }

    /// Accetta e serve connessioni finché il listener è valido.
    ///
    /// Non esiste un'uscita riuscita in D5.1: il processo resta residente e un
    /// errore di accettazione è restituito al chiamante, che non dichiara più
    /// una prontezza valida.
    pub fn serve(&self) -> Result<Infallible, AdminError> {
        loop {
            match self.bound.listener().accept() {
                Ok((stream, _address)) => self.dispatch(stream)?,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => {
                    return Err(AdminError::Transport {
                        detail: format!("accettazione fallita: {error}"),
                    });
                }
            }
        }
    }

    fn dispatch(&self, stream: UnixStream) -> Result<(), AdminError> {
        // Un peer di un altro account o con credenziali illeggibili chiude solo
        // la propria connessione: il daemon non si arresta per una connessione
        // rifiutata. La radice 0700 rende comunque irraggiungibile l'endpoint
        // dagli altri account.
        if let Err(error) = require_same_account(platform::peer_uid(&stream), platform::euid()) {
            eprintln!("totum-daemon: connessione amministrativa rifiutata: {error}");
            return Ok(());
        }
        if self.live.load(Ordering::Acquire) >= MAX_CONNECTIONS {
            return Ok(());
        }
        self.live.fetch_add(1, Ordering::AcqRel);
        let status = self.status.clone();
        let live = Arc::clone(&self.live);
        match thread::Builder::new()
            .name("totum-admin".to_owned())
            .spawn(move || {
                let _slot = Slot(live);
                handle(stream, status);
            }) {
            Ok(_) => Ok(()),
            Err(error) => {
                // Il thread non è partito: lo slot va restituito qui.
                self.live.fetch_sub(1, Ordering::AcqRel);
                Err(AdminError::ThreadUnavailable {
                    detail: error.to_string(),
                })
            }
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

fn handle(mut stream: UnixStream, status: Status) {
    let deadline = Instant::now() + EXCHANGE_TIMEOUT;
    let Ok(document) = super::frame::read_document(&mut stream, deadline) else {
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
    let _ = super::frame::write_document(&mut stream, text.as_bytes(), deadline);
}

/// Confronta l'account del peer con quello atteso.
///
/// È separato dalla lettura nativa per poter provare i due rifiuti senza
/// privilegi; con due account reali la prova è quella dell'harness TB-08.
pub(super) fn require_same_account(
    peer: std::io::Result<u32>,
    expected: u32,
) -> Result<(), AdminError> {
    match peer {
        Ok(uid) if uid == expected => Ok(()),
        Ok(uid) => Err(AdminError::ForeignClient {
            expected,
            actual: uid,
        }),
        Err(error) => Err(AdminError::PeerUnavailable {
            detail: error.to_string(),
        }),
    }
}
