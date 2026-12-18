//! Listener amministrativo: connessioni brevi, una richiesta e una risposta.
//!
//! Il listener accetta soltanto sulla superficie A e soltanto `getStatus`, i
//! messaggi della finestra di pairing, quelli dell'amministrazione dei
//! controller e `shutdown`. Ogni connessione ha una scadenza complessiva di
//! [`EXCHANGE_TIMEOUT`] e un thread proprio, entro il limite di
//! [`MAX_CONNECTIONS`] connessioni servite contemporaneamente: un client lento
//! o malformato occupa un solo slot e non impedisce agli altri di ricevere una
//! risposta. Un client di un altro account viene chiuso prima di leggere il
//! frame.
//!
//! Una richiesta non valida — frame vuoto, oltre il limite, troncato, JSON non
//! valido, superficie o tipo diversi o versione incompatibile — chiude la
//! connessione senza risposta di successo; il listener resta in servizio.
//!
//! Dal D15 (AD-051) il ciclo di accettazione ha un'uscita ordinata: il socket
//! in ascolto è non bloccante e, quando nessuna connessione è in arrivo, il
//! thread attende la richiesta di arresto per al più [`ACCEPT_POLL`]. La
//! richiesta lo risveglia subito e il ciclo termina, senza più accettare: le
//! connessioni già accettate concludono il proprio scambio nei loro thread.

use std::io::ErrorKind;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use totum_contract::{Message, decode, encode};

use crate::platform;
use crate::shutdown::Shutdown;

use super::endpoint::Bound;
use super::error::AdminError;
use super::status::Status;
use super::{EXCHANGE_TIMEOUT, MAX_CONNECTIONS, ResidentHandle};
use crate::resident::SummaryCell;

/// Attesa del ciclo di accettazione quando nessuna connessione è in arrivo.
const ACCEPT_POLL: Duration = Duration::from_millis(50);

/// Attesa fra due controlli delle connessioni in corso nell'arresto ordinato.
const RELEASE_POLL: Duration = Duration::from_millis(10);

/// Endpoint in ascolto con il conteggio delle connessioni servite.
#[derive(Debug)]
pub struct Listener {
    bound: Bound,
    live: Arc<AtomicUsize>,
    status: Status,
    pairing: ResidentHandle,
}

impl Listener {
    /// Crea e protegge l'endpoint sotto la radice bloccata.
    pub(crate) fn bind(
        root: &platform::SharedRoot,
        identity: &crate::identity::Identity,
    ) -> Result<Self, AdminError> {
        Ok(Self {
            bound: Bound::bind(root, super::EndpointKind::Admin)?,
            live: Arc::new(AtomicUsize::new(0)),
            status: Status::new(identity),
            pairing: ResidentHandle::default(),
        })
    }

    /// Finestra di pairing del processo residente (D12 P6); il thread
    /// dell'hub vi collega il servizio all'avvio.
    pub(crate) fn pairing(&self) -> &ResidentHandle {
        &self.pairing
    }

    /// Percorso nominale dell'endpoint in ascolto.
    pub fn endpoint_path(&self) -> &Path {
        self.bound.path()
    }

    /// Stato riportato ai client.
    pub fn status(&self) -> &Status {
        &self.status
    }

    /// Cella del riepilogo dell'hub residente, che lo stato riporta (M2.3).
    pub fn summary(&self) -> SummaryCell {
        self.status.summary()
    }

    /// Limite effettivo di connessioni servite contemporaneamente.
    pub fn max_connections(&self) -> usize {
        MAX_CONNECTIONS
    }

    /// Accetta e serve connessioni finché non è richiesto l'arresto ordinato.
    ///
    /// Il socket in ascolto è non bloccante: senza connessioni in arrivo il
    /// ciclo attende la richiesta di arresto per al più [`ACCEPT_POLL`], e la
    /// richiesta lo risveglia subito. Al ritorno il listener non accetta più e
    /// le connessioni già accettate stanno concludendo nei loro thread; chi
    /// chiama prosegue con [`Self::stop`]. Un errore di accettazione è restituito
    /// al chiamante, che non dichiara più una prontezza valida.
    pub fn serve(&self, shutdown: &Shutdown) -> Result<(), AdminError> {
        self.bound
            .set_nonblocking(true)
            .map_err(|error| AdminError::Transport {
                detail: format!("listener non impostabile in modalità non bloccante: {error}"),
            })?;
        while !shutdown.is_requested() {
            match self.bound.listener().accept() {
                Ok((stream, _address)) => self.dispatch(stream)?,
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    shutdown.wait_timeout(ACCEPT_POLL);
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => {
                    return Err(AdminError::Transport {
                        detail: format!("accettazione fallita: {error}"),
                    });
                }
            }
        }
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

    /// Arresto ordinato (D15): il canale smette di accettare e viene
    /// rilasciato.
    ///
    /// Attende che le connessioni in corso concludano — al più entro il limite
    /// dello scambio e la scadenza complessiva `deadline` — poi chiude il
    /// socket e rimuove `admin.sock` con la sua evidenza, soltanto se coincidono
    /// ancora con le voci create da questo processo. Una voce diversa resta al
    /// suo posto ed è restituita come diagnosi, non come errore d'uscita.
    /// Restituisce quante connessioni non hanno fatto in tempo a concludere.
    pub fn stop(&mut self, deadline: Instant) -> Result<usize, AdminError> {
        let exchange = (Instant::now() + EXCHANGE_TIMEOUT).min(deadline);
        let left = if self.wait_idle(exchange) {
            0
        } else {
            self.in_flight()
        };
        self.bound.remove()?;
        Ok(left)
    }

    fn dispatch(&self, stream: UnixStream) -> Result<(), AdminError> {
        // Il listener è non bloccante e su BSD e macOS lo stato del listener
        // è ereditato dal socket accettato: la connessione torna bloccante,
        // perché le sue letture e scritture si governano con le scadenze.
        if let Err(error) = stream.set_nonblocking(false) {
            eprintln!("totum-daemon: connessione amministrativa chiusa: {error}");
            return Ok(());
        }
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
        let pairing = self.pairing.clone();
        let live = Arc::clone(&self.live);
        match thread::Builder::new()
            .name("totum-admin".to_owned())
            .spawn(move || {
                let _slot = Slot(live);
                handle(stream, status, pairing);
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

fn handle(mut stream: UnixStream, status: Status, pairing: ResidentHandle) {
    let deadline = Instant::now() + EXCHANGE_TIMEOUT;
    let Ok(document) = super::frame::read_document(&mut stream, deadline) else {
        return;
    };
    let Ok(request) = decode(&document) else {
        return;
    };
    let Message { envelope, body } = request;
    let Some(response) = super::respond(&status, &pairing, envelope, body) else {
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
/// privilegi; con due account reali la prova è quella dell'harness TB-08. Lo
/// stesso controllo è usato dall'endpoint del controller (M3.2).
pub(crate) fn require_same_account(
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
