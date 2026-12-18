//! Endpoint del controller di prova: il socket `controller.sock` nella radice
//! di stato (M3.2, AD-032).
//!
//! L'endpoint è creato con le stesse primitive del canale amministrativo
//! ([`crate::admin::endpoint`]), specializzate sul nome del file: stessa
//! creazione protetta nella radice 0700, stessa modalità 0600 imposta e
//! verificata, stessa evidenza persistita `controller.sock.evidence` e stessa
//! regola di recupero del residuo sotto il lock. Non si duplica il codice.

use std::fmt;
use std::io;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::path::Path;

use crate::admin::{AdminError, EndpointKind, endpoint::Bound};
use crate::platform::SharedRoot;

/// Socket del controller in ascolto, con la voce che lo rappresenta.
pub(crate) struct Endpoint {
    bound: Bound,
}

impl Endpoint {
    /// Crea e protegge `controller.sock` sotto la radice bloccata, recuperando
    /// soltanto un residuo riconosciuto come proprio.
    pub(crate) fn bind(root: &SharedRoot) -> Result<Self, AdminError> {
        Ok(Self {
            bound: Bound::bind(root, EndpointKind::Controller)?,
        })
    }

    /// Percorso nominale dell'endpoint in ascolto.
    pub(crate) fn path(&self) -> &Path {
        self.bound.path()
    }

    /// Modalità bloccante o non bloccante del socket in ascolto (D15): un
    /// listener non bloccante consente al ciclo di accettazione di uscire sulla
    /// richiesta di arresto invece di restare dentro `accept`.
    pub(crate) fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        self.bound.set_nonblocking(nonblocking)
    }

    /// Attende una connessione.
    pub(crate) fn accept(&self) -> io::Result<(UnixStream, SocketAddr)> {
        self.bound.listener().accept()
    }

    /// Chiude il socket in ascolto e rimuove `controller.sock` con la sua
    /// evidenza, soltanto se coincidono ancora con le voci create da questo
    /// processo (D15): l'arresto ordinato ne riporta l'esito.
    pub(crate) fn remove(&mut self) -> Result<(), AdminError> {
        self.bound.remove()
    }
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Endpoint")
            .field("path", &self.path())
            .finish()
    }
}
