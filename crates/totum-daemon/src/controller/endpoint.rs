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

    /// Attende una connessione.
    pub(crate) fn accept(&self) -> io::Result<(UnixStream, SocketAddr)> {
        self.bound.listener().accept()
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
