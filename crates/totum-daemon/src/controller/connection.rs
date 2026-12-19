//! Servizio di una connessione all'endpoint del controller (M3.2, M3.3).
//!
//! Il servizio di una connessione è lo stesso sul socket di dominio Unix e
//! sulla named pipe di Windows: due thread che non toccano l'hub. Uno legge i
//! frame del client e li passa al thread dell'hub con [`HubHandle`]; l'altro
//! scrive i frame che l'hub accoda sul canale in uscita, limitato a
//! [`OUTBOUND_CAPACITY`] messaggi. Cambia soltanto il trasporto
//! ([`Io`](super::transport::Io)), che il listener fornisce.
//!
//! La conversazione:
//!
//! - il primo messaggio deve essere `streamOpen`; poi `streamOpen`,
//!   `commandSubmit`, `commandLookup` e, da N3 (AD-059), `startSession` e
//!   `listProjects`;
//! - un frame vuoto, oltre il limite, troncato, un documento che il contratto
//!   rifiuta o un messaggio che la conversazione non ammette chiudono la
//!   connessione senza risposta;
//! - un frame iniziato deve completarsi entro [`EXCHANGE_TIMEOUT`]; l'attesa
//!   del primo byte non ha scadenza, perché una connessione di `watch` resta
//!   muta per ore;
//! - l'account del client è verificato una volta per connessione, dopo il
//!   prefisso del primo frame e prima del suo corpo: su Windows
//!   l'impersonazione della pipe richiede un messaggio già letto e nessun
//!   corpo è allocato prima della verifica (AD-024, AD-033). Una verifica
//!   fallita chiude la connessione senza risposta.
//!
//! Chiudere la connessione, da una parte o dall'altra, vuol dire tre cose:
//! `disconnect` sullo stream — il cursore resta valido e il client lo può
//! ripresentare —, chiusura del trasporto, che interrompe anche l'attesa
//! dell'altro thread, e rilascio del canale in uscita.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;
use std::time::Instant;

use totum_contract::decode;
use totum_contract::message::{Body, ControllerMessage};

use crate::admin::{AdminError, EXCHANGE_TIMEOUT, Lead};

use super::service::{ConnId, Request};
use super::transport::{Io, Link};
use super::{Frame, OUTBOUND_CAPACITY, WRITE_TIMEOUT};

/// Canale verso il thread dell'hub, condiviso fra il listener e i thread che
/// leggono le connessioni. È l'unico modo in cui l'endpoint parla con l'hub.
#[derive(Clone, Debug)]
pub(crate) struct HubHandle(Arc<SyncSender<Request>>);

impl HubHandle {
    pub(crate) fn new(requests: SyncSender<Request>) -> Self {
        Self(Arc::new(requests))
    }

    /// Consegna una richiesta al thread dell'hub, attendendo soltanto che il
    /// canale abbia spazio. Falso se l'hub non c'è più.
    fn send(&self, request: Request) -> bool {
        self.0.send(request).is_ok()
    }
}

/// Verifica dell'account del peer: chiamata una volta per connessione, dopo il
/// prefisso del primo frame e prima del suo corpo.
pub(crate) type Verifier = Box<dyn FnOnce() -> Result<(), AdminError> + Send>;

/// Ciò che i due thread di una connessione trattiengono finché vivono. Il
/// listener che limita il numero di connessioni vi mette il proprio slot, così
/// lo slot è libero solo quando entrambi i thread sono terminati.
pub(crate) type Held = Arc<dyn Send + Sync>;

/// Servizio di una connessione: avvia il thread che scrive e, sul thread
/// corrente, legge fino alla chiusura.
///
/// Il canale in uscita passa all'hub con il primo `streamOpen` e, quando
/// l'hub lo rilascia, il thread che scrive chiude la connessione. Al ritorno la
/// lettura è finita e la chiusura è stata chiesta all'altro thread; il thread
/// che scrive può essere ancora vivo e termina quando l'hub rilascia il
/// canale, come dice il [`JoinHandle`] restituito — `None` se non è partito,
/// e in tal caso la connessione è già chiusa.
pub(crate) fn serve(
    link: Link,
    conn: ConnId,
    hub: HubHandle,
    held: Held,
    verify: Verifier,
) -> Option<thread::JoinHandle<()>> {
    let (outbound, inbound) = sync_channel::<Frame>(OUTBOUND_CAPACITY);
    let writer_link = Arc::clone(&link);
    let writer_held = Arc::clone(&held);
    let writer = thread::Builder::new()
        .name("totum-controller-io".to_owned())
        .spawn(move || {
            let _held = writer_held;
            write_loop(writer_link.as_ref(), &inbound);
        });
    let writer = match writer {
        Ok(writer) => writer,
        Err(_) => {
            link.close();
            return None;
        }
    };
    read_loop(link.as_ref(), conn, hub, Some(outbound), Some(verify));
    Some(writer)
}

/// Scrive sulla connessione i frame che l'hub accoda, nell'ordine. Un frame
/// che il client non riceve entro [`WRITE_TIMEOUT`] è un consumatore lento e
/// chiude la connessione. Quando l'hub rilascia il canale, la connessione è
/// chiusa: la chiusura interrompe anche il thread che legge.
fn write_loop(link: &dyn Io, inbound: &Receiver<Frame>) {
    for frame in inbound {
        let deadline = Instant::now() + WRITE_TIMEOUT;
        if link.write_frame(&frame, deadline).is_err() {
            break;
        }
    }
    link.close();
}

/// Legge i frame del client e li passa all'hub, poi chiude la connessione da
/// entrambi i lati e lo dice all'hub.
fn read_loop(
    link: &dyn Io,
    conn: ConnId,
    hub: HubHandle,
    mut outbound: Option<SyncSender<Frame>>,
    mut verify: Option<Verifier>,
) {
    let mut opened = false;
    loop {
        // Il primo byte non ha scadenza; il frame iniziato sì.
        let first = match link.await_lead(None) {
            Ok(Lead::Byte(first)) => first,
            Ok(Lead::Closed | Lead::Silent) => break,
            Err(_) => break,
        };
        let deadline = Instant::now() + EXCHANGE_TIMEOUT;
        let length = match link.read_header(first, deadline) {
            Ok(length) => length,
            Err(_) => break,
        };
        // L'account del client si verifica qui, una volta per connessione: il
        // prefisso è già stato letto e il corpo non è ancora stato allocato.
        if let Some(verify) = verify.take()
            && let Err(error) = verify()
        {
            eprintln!("totum-daemon: connessione del controller rifiutata: {error}");
            break;
        }
        let document = match link.read_body(length, deadline) {
            Ok(document) => document,
            Err(_) => break,
        };
        let message = match decode(&document) {
            Ok(message) => message,
            Err(_) => break,
        };
        let request = match (opened, message.body) {
            (false, Body::Controller(ControllerMessage::StreamOpen(open))) => {
                // Il canale in uscita passa all'hub con il primo messaggio e
                // qui viene rilasciato: quando l'hub lo rilascia, la
                // connessione si chiude.
                let Some(outbound_link) = outbound.take() else {
                    break;
                };
                opened = true;
                Request::Open {
                    conn,
                    link: outbound_link,
                    open,
                    request: message.envelope.message_id,
                }
            }
            (true, Body::Controller(ControllerMessage::StreamOpen(open))) => Request::Stream {
                conn,
                open,
                request: message.envelope.message_id,
            },
            (true, Body::Controller(ControllerMessage::CommandSubmit(submit))) => {
                Request::Submit { conn, submit }
            }
            (true, Body::Controller(ControllerMessage::StartSession(start))) => {
                Request::Start { conn, start }
            }
            (true, Body::Controller(ControllerMessage::ListProjects(_))) => Request::Projects {
                conn,
                request: message.envelope.message_id,
            },
            (true, Body::Controller(ControllerMessage::CommandLookup(lookup))) => {
                Request::Lookup { conn, lookup }
            }
            // Un documento che la conversazione non ammette.
            _ => break,
        };
        if !hub.send(request) {
            break;
        }
    }
    link.close();
    let _ = hub.send(Request::Disconnect { conn });
}
