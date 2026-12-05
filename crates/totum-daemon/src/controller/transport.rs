//! Trasporto di una connessione all'endpoint del controller (M3.2, M3.3).
//!
//! [`Io`] è ciò che il thread che legge e quello che scrivono fanno su una
//! connessione. La conversazione ([`super::connection`]) e il client della CLI
//! ([`super::client::Client`]) usano soltanto questo, così il servizio non
//! distingue la piattaforma e il codice non è duplicato:
//!
//! - su macOS e Linux la connessione è un socket di dominio Unix
//!   ([`UnixIo`]): due descrittori dello stesso socket, uno per thread, e la
//!   chiusura di un lato è uno `shutdown` che sveglia anche l'altro thread;
//! - su Windows è un'istanza di named pipe sovrapposta ([`Pipe`]), condivisa
//!   dai due thread: ogni operazione ha la propria struttura `OVERLAPPED` e
//!   l'attesa del primo byte, senza scadenza, è interrotta dalla chiusura
//!   dell'altro thread con `CancelIoEx` (AD-033).
//!
//! In entrambi i casi il primo byte di un frame si attende senza scadenza —
//! una connessione di `watch` resta muta per ore — o entro la pazienza del
//! client, e un frame iniziato deve completarsi entro
//! [`EXCHANGE_TIMEOUT`](crate::admin::EXCHANGE_TIMEOUT).
//!
//! Il client, prima di inviare qualunque cosa, verifica l'account del server:
//! l'UID del peer su Unix, il SID e il percorso immagine del processo server su
//! Windows (AD-024).

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::ControllerError;
use crate::admin::{AdminError, Lead};

/// Operazioni su una connessione all'endpoint del controller.
///
/// Il thread che legge usa [`Self::await_lead`], [`Self::read_header`] e
/// [`Self::read_body`]; quello che scrive [`Self::write_frame`]; entrambi
/// possono chiamare [`Self::close`], che chiude la connessione da questo lato
/// e interrompe l'attesa dell'altro thread.
pub(crate) trait Io: Send + Sync + fmt::Debug {
    /// Attende il primo byte del frame successivo. Senza `patience` per
    /// sempre; con, al più quel tempo, e [`Lead::Silent`] lascia la
    /// connessione aperta senza aver consumato nulla.
    fn await_lead(&self, patience: Option<Duration>) -> Result<Lead, AdminError>;

    /// Completa il prefisso di cui il primo byte è arrivato e restituisce la
    /// lunghezza dichiarata, già validata dal contratto.
    fn read_header(&self, first: u8, deadline: Instant) -> Result<usize, AdminError>;

    /// Legge il corpo della lunghezza validata.
    fn read_body(&self, length: usize, deadline: Instant) -> Result<Vec<u8>, AdminError>;

    /// Scrive un frame completo entro la scadenza.
    fn write_frame(&self, frame: &[u8], deadline: Instant) -> Result<(), AdminError>;

    /// Chiude la connessione da questo lato, interrompendo anche l'attesa
    /// dell'altro thread. Ripeterla non cambia nulla.
    fn close(&self);
}

/// Connessione condivisa fra i thread che la servono, o posseduta dal client.
pub(crate) type Link = Arc<dyn Io>;

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use self::unix::{UnixIo, connect};

/// Socket di dominio Unix (M3.2).
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod unix {
    use std::io::{self, ErrorKind};
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::{Mutex, MutexGuard, PoisonError};
    use std::time::Instant;

    use super::{AdminError, ControllerError, Duration, Io, Lead, Link};
    use crate::admin::client::require_server_account;
    use crate::admin::{frame, server::require_same_account};
    use crate::platform;

    /// Connessione su socket di dominio Unix: tre descrittori dello stesso
    /// socket — uno per il thread che legge, uno per quello che scrive e uno
    /// soltanto per chiudere.
    ///
    /// I due lati si usano dietro un lock, che nessuna operazione tiene oltre
    /// la propria attesa; la chiusura invece passa da un descrittore che non
    /// si blocca mai sui lock, perché è chiamata proprio mentre l'altro thread
    /// attende dentro la propria operazione.
    #[derive(Debug)]
    pub(crate) struct UnixIo {
        reader: Mutex<UnixStream>,
        writer: Mutex<UnixStream>,
        closer: UnixStream,
    }

    impl UnixIo {
        /// I lati di un socket connesso.
        pub(crate) fn pair(stream: UnixStream) -> io::Result<Self> {
            let writer = stream.try_clone()?;
            let closer = stream.try_clone()?;
            Ok(Self {
                reader: Mutex::new(stream),
                writer: Mutex::new(writer),
                closer,
            })
        }

        /// Confronta l'account del peer con quello del processo.
        pub(crate) fn verify_peer(&self) -> Result<(), AdminError> {
            let stream = Self::lock(&self.reader);
            require_same_account(platform::peer_uid(&stream), platform::euid())
        }

        /// Il lock non è mai conteso — un thread per lato — e le operazioni sui
        /// socket non vanno in panico su input esterni: un lock avvelenato si
        /// riusa piuttosto che propagare il panico.
        fn lock(stream: &Mutex<UnixStream>) -> MutexGuard<'_, UnixStream> {
            stream.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    impl Io for UnixIo {
        fn await_lead(&self, patience: Option<Duration>) -> Result<Lead, AdminError> {
            frame::await_first_byte(&mut Self::lock(&self.reader), patience)
        }

        fn read_header(&self, first: u8, deadline: Instant) -> Result<usize, AdminError> {
            frame::read_header_after(&mut Self::lock(&self.reader), first, deadline)
        }

        fn read_body(&self, length: usize, deadline: Instant) -> Result<Vec<u8>, AdminError> {
            frame::read_body_after(&mut Self::lock(&self.reader), length, deadline)
        }

        fn write_frame(&self, document: &[u8], deadline: Instant) -> Result<(), AdminError> {
            frame::write_document(&mut Self::lock(&self.writer), document, deadline)
        }

        fn close(&self) {
            // `shutdown` vale per il socket, quindi per tutti i descrittori:
            // chiude questo lato e sveglia l'altro thread anche se attende.
            // Nessun lock: l'altro thread può tenere il proprio finché attende.
            let _ = self.closer.shutdown(Shutdown::Both);
        }
    }

    /// Apre la connessione all'endpoint e verifica l'account del server prima
    /// di restituirla.
    pub(crate) fn connect(endpoint: &Path) -> Result<Link, ControllerError> {
        let stream =
            UnixStream::connect(endpoint).map_err(|error| connect_error(endpoint, &error))?;
        require_server_account(platform::peer_uid(&stream), platform::euid())?;
        let io = UnixIo::pair(stream).map_err(|error| ControllerError::Connect {
            endpoint: endpoint.to_path_buf(),
            detail: error.to_string(),
        })?;
        Ok(Arc::new(io))
    }

    /// Un endpoint assente o non in ascolto non è distinguibile da un
    /// `local-test` non abilitato: la scoperta non li distingue.
    fn connect_error(endpoint: &Path, error: &io::Error) -> ControllerError {
        match error.kind() {
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => ControllerError::EndpointAbsent {
                endpoint: endpoint.to_path_buf(),
            },
            _ => ControllerError::Connect {
                endpoint: endpoint.to_path_buf(),
                detail: error.to_string(),
            },
        }
    }
}

#[cfg(windows)]
pub(crate) use self::windows::connect;
#[cfg(all(windows, test))]
pub(crate) use self::windows::connect_at;

/// Named pipe sovrapposta (M3.3, AD-033).
#[cfg(windows)]
mod windows {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Instant;

    use super::{AdminError, ControllerError, Duration, Io, Lead, Link};
    use crate::admin::pipe::Pipe;
    use crate::admin::{
        EndpointKind, expected_daemon_path, frame, pipe_connect_error, verify_server,
    };

    /// Apre la pipe e verifica il processo server — SID corrente e immagine
    /// `totum-daemon.exe` accanto a `totum` — prima di restituirla: una
    /// discrepanza è un endpoint non raggiungibile, mai una risposta valida.
    pub(crate) fn connect(endpoint: &Path) -> Result<Link, ControllerError> {
        let expected = expected_daemon_path()?;
        connect_verified(endpoint, &expected)
    }

    /// Come [`connect`], con il processo server atteso iniettabile dalle prove.
    #[cfg(test)]
    pub(crate) fn connect_at(
        endpoint: &Path,
        expected_daemon: &Path,
    ) -> Result<Link, ControllerError> {
        connect_verified(endpoint, expected_daemon)
    }

    fn connect_verified(endpoint: &Path, expected_daemon: &Path) -> Result<Link, ControllerError> {
        let pipe = Pipe::open(endpoint.as_os_str())
            .map_err(|error| pipe_connect_error(EndpointKind::Controller, endpoint, &error))?;
        verify_server(&pipe, expected_daemon)?;
        Ok(Arc::new(pipe))
    }

    impl Io for Pipe {
        fn await_lead(&self, patience: Option<Duration>) -> Result<Lead, AdminError> {
            frame::await_first_byte(self, patience)
        }

        fn read_header(&self, first: u8, deadline: Instant) -> Result<usize, AdminError> {
            frame::read_header_after(self, first, deadline)
        }

        fn read_body(&self, length: usize, deadline: Instant) -> Result<Vec<u8>, AdminError> {
            frame::read_body(self, length, deadline)
        }

        fn write_frame(&self, document: &[u8], deadline: Instant) -> Result<(), AdminError> {
            frame::write_document(self, document, deadline)
        }

        fn close(&self) {
            // La chiusura annulla anche la lettura senza scadenza dell'altro
            // thread e impedisce scritture nuove su questa connessione.
            Pipe::shutdown(self);
        }
    }
}
