//! Servizio dell'endpoint del controller sul thread dell'hub (M3.2, AD-032).
//!
//! [`Service`] è il lato dell'endpoint che parla con l'hub: riceve le richieste
//! dei thread di connessione ([`Request`]), le traduce in chiamate all'hub e
//! accoda le risposte sul canale in uscita di ogni connessione. Vive soltanto
//! sul thread dell'hub, che resta il solo proprietario dell'hub (AD-029): i
//! thread delle connessioni non toccano l'hub e parlano soltanto per canali.
//!
//! Regole del servizio:
//!
//! - ogni connessione ha al più uno stream aperto; il primo messaggio deve
//!   essere `streamOpen`, un secondo `streamOpen` mentre uno stream è aperto
//!   chiude la connessione, e dopo `resyncRequired` lo stream non è più aperto
//!   e se ne può aprire un altro;
//! - `commandSubmit` e `commandLookup` viaggiano su uno stream aperto: su una
//!   connessione senza stream aperto, per esempio dopo `resyncRequired`, sono
//!   una violazione e chiudono la connessione;
//! - una connessione che si chiude, da una parte o dall'altra, chiama
//!   `disconnect` sul suo stream: il cursore resta valido e il client lo può
//!   ripresentare;
//! - un rifiuto dell'autorizzazione diventa una ricevuta `rejected`; ogni
//!   altro errore dell'hub su un comando chiude la connessione, e un errore che
//!   coinvolge una scrittura blocca l'hub, come fa il giro di supervisione;
//! - se il canale in uscita di una connessione è pieno, l'hub chiude lo stream
//!   e la connessione senza mai bloccarsi: il client riprende con il cursore;
//! - ogni giro serve gli stream aperti: consegne di `poll` a lotti di
//!   [`POLL_LIMIT`] e, dopo [`HEARTBEAT_INTERVAL`] senza consegne, un battito;
//! - un errore di lettura del journal chiude la connessione e non blocca
//!   l'hub, perché nulla è stato scritto;
//! - un documento dello stream che da solo non sta in un messaggio non si
//!   consegna: la traduzione lo salta, lo segnala senza contenuto e il
//!   cursore avanza oltre, così uno snapshot o una consegna troppo grande non
//!   chiudono la connessione a ogni tentativo.

use std::collections::BTreeMap;
use std::sync::mpsc::{SyncSender, TrySendError};
use std::time::Instant;

use totum_contract::encode;
use totum_contract::ids::MessageId;
use totum_contract::message::Message;
use totum_contract::surface_b::{CommandLookup, CommandSubmit, StreamOpen};

use crate::hub::{Hub, HubError, involves_a_write};
use crate::streaming::{self, CloseReason, StreamError, StreamId};

use super::wire::{self, Outbound, WireError};
use super::{Frame, HEARTBEAT_INTERVAL, POLL_LIMIT};

/// Identificativo di una connessione, assegnato dall'endpoint e mai riusato
/// nel processo.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct ConnId(u64);

impl ConnId {
    pub(crate) fn new(value: u64) -> Self {
        Self(value)
    }
}

/// Richiesta di un thread di connessione al thread dell'hub.
#[derive(Debug)]
pub(crate) enum Request {
    /// Il primo messaggio della connessione: ne crea il legame, con il canale
    /// in uscita, e apre lo stream.
    Open {
        conn: ConnId,
        link: SyncSender<Frame>,
        open: StreamOpen,
        request: MessageId,
    },
    /// Uno `streamOpen` successivo: la riapertura dopo `resyncRequired`, oppure
    /// una violazione se uno stream è ancora aperto.
    Stream {
        conn: ConnId,
        open: StreamOpen,
        request: MessageId,
    },
    /// Un comando del controller.
    Submit { conn: ConnId, submit: CommandSubmit },
    /// La consultazione di un comando del controller.
    Lookup { conn: ConnId, lookup: CommandLookup },
    /// La connessione si è chiusa: lo stream va disconnesso.
    Disconnect { conn: ConnId },
}

/// Legame con una connessione, sul thread dell'hub.
#[derive(Debug)]
struct Link {
    /// Canale in uscita, letto dal thread che scrive sulla connessione:
    /// rilasciarlo chiude la connessione.
    outbound: SyncSender<Frame>,
    /// Stream aperto, se la connessione ne ha uno.
    stream: Option<StreamId>,
    /// Numero d'ordine della prossima consegna sullo stream: conta soltanto i
    /// documenti consegnati.
    seq: u64,
    /// Istante dell'ultima consegna, o dell'apertura dello stream.
    delivered: Instant,
    /// Istante dell'ultimo battito.
    beat: Option<Instant>,
}

/// Servizio dell'endpoint sul thread dell'hub.
#[derive(Debug)]
pub(crate) struct Service {
    controller: String,
    links: BTreeMap<ConnId, Link>,
    ids: wire::Ids,
}

/// Codifica i messaggi nell'ordine in cui vanno spediti.
fn frames(messages: Vec<Message>) -> Result<Vec<Frame>, WireError> {
    messages
        .into_iter()
        .map(|message| Ok(encode(&message)?.into_bytes()))
        .collect()
}

impl Service {
    /// Servizio che parla nell'hub a nome del controller indicato, che deve
    /// esservi già registrato.
    pub(crate) fn new(controller: impl Into<String>) -> Self {
        Self {
            controller: controller.into(),
            links: BTreeMap::new(),
            ids: wire::Ids::new(),
        }
    }

    /// Numero di connessioni note.
    #[cfg(test)]
    pub(crate) fn connections(&self) -> usize {
        self.links.len()
    }

    /// Vero se almeno una connessione ha uno stream aperto: soltanto allora un
    /// giro ha qualcosa da consegnare o da battere.
    pub(crate) fn has_streams(&self) -> bool {
        self.links.values().any(|link| link.stream.is_some())
    }

    /// Serve una richiesta. `Err` soltanto quando l'errore coinvolge una
    /// scrittura e l'hub va bloccato; ogni altro esito, compresa la chiusura
    /// della connessione, è gestito qui.
    pub(crate) fn serve(
        &mut self,
        hub: &mut Hub,
        request: Request,
        now: Instant,
    ) -> Result<(), HubError> {
        match request {
            Request::Open {
                conn,
                link,
                open,
                request,
            } => self.open(hub, conn, Some(link), open, request, now),
            Request::Stream {
                conn,
                open,
                request,
            } => self.open(hub, conn, None, open, request, now),
            Request::Submit { conn, submit } => self.submit(hub, conn, submit),
            Request::Lookup { conn, lookup } => self.lookup(hub, conn, lookup),
            Request::Disconnect { conn } => {
                self.close(hub, conn);
                Ok(())
            }
        }
    }

    /// Un giro degli stream aperti: consegne e battiti. Vero se ha consegnato
    /// qualcosa, così il giro seguente non attende.
    pub(crate) fn poll(&mut self, hub: &mut Hub, now: Instant) -> bool {
        let mut delivered = false;
        for conn in self.links.keys().copied().collect::<Vec<_>>() {
            let Some(stream) = self.links.get(&conn).and_then(|link| link.stream) else {
                continue;
            };
            match hub.poll(stream, POLL_LIMIT) {
                Ok(poll) if poll.deliveries.is_empty() => {
                    self.heartbeat(hub, conn, stream, now);
                }
                Ok(poll) => {
                    let first = self.links.get(&conn).map_or(1, |link| link.seq);
                    match wire::deliveries(&mut self.ids, &poll.deliveries, first) {
                        Ok(outbound) => {
                            delivered |= self.emit(hub, conn, outbound, now);
                        }
                        Err(error) => self.undeliverable(hub, conn, error),
                    }
                }
                Err(HubError::Stream(StreamError::Closed(reason))) => {
                    self.closed_by_journal(hub, conn, reason);
                }
                Err(error) => {
                    eprintln!(
                        "totum-daemon: stream del controller interrotto: {error}; la connessione è chiusa"
                    );
                    self.close(hub, conn);
                }
            }
        }
        delivered
    }

    /// Risponde a uno `streamOpen`. `link` è il canale in uscita al primo
    /// messaggio della connessione; poi il legame lo conserva già.
    fn open(
        &mut self,
        hub: &mut Hub,
        conn: ConnId,
        link: Option<SyncSender<Frame>>,
        open: StreamOpen,
        request: MessageId,
        now: Instant,
    ) -> Result<(), HubError> {
        let outbound = match link {
            Some(link) => link,
            None => match self.links.get(&conn) {
                // Un secondo `streamOpen` mentre uno stream è aperto chiude la
                // connessione.
                Some(current) if current.stream.is_some() => {
                    self.close(hub, conn);
                    return Ok(());
                }
                Some(current) => current.outbound.clone(),
                None => return Ok(()),
            },
        };
        let mut stream = None;
        let opened = match open.cursor {
            None => match hub.snapshot(&self.controller) {
                Ok(snapshot) => {
                    stream = Some(snapshot.stream);
                    wire::snapshot(&mut self.ids, &snapshot.events, &snapshot.cursor, &request)
                }
                Err(error) => return self.unreadable(hub, conn, "snapshot", error),
            },
            Some(cursor) => {
                match hub.resume(
                    &self.controller,
                    &streaming::Cursor::from_token(cursor.as_str()),
                ) {
                    Ok(streaming::Resume::Resumed {
                        stream: resumed,
                        cursor,
                        deliveries,
                        up_to_date,
                    }) => {
                        stream = Some(resumed);
                        // La ripresa apre uno stream nuovo: il numero d'ordine
                        // delle consegne riparte da uno.
                        wire::resumed(&mut self.ids, &cursor, &deliveries, up_to_date, &request, 1)
                    }
                    Ok(streaming::Resume::ResyncRequired { reason }) => {
                        // Lo stream non è aperto: il client può riaprire sulla
                        // stessa connessione.
                        wire::resync(&mut self.ids, reason, Some(&request)).map(Outbound::from)
                    }
                    Err(error) => return self.unreadable(hub, conn, "ripresa", error),
                }
            }
        };
        let opened = match opened {
            Ok(opened) => opened,
            Err(error) => {
                self.undeliverable(hub, conn, error);
                return Ok(());
            }
        };
        self.links.insert(
            conn,
            Link {
                outbound,
                stream,
                seq: 1,
                delivered: now,
                beat: None,
            },
        );
        self.emit(hub, conn, opened, now);
        Ok(())
    }

    /// Registra un comando: la ricevuta è quella dell'hub, oppure la ricevuta
    /// di rifiuto di una decisione negata dall'autorizzazione. Ogni altro
    /// errore chiude la connessione, e quello che coinvolge una scrittura
    /// blocca l'hub.
    fn submit(
        &mut self,
        hub: &mut Hub,
        conn: ConnId,
        submit: CommandSubmit,
    ) -> Result<(), HubError> {
        if !self.stream_open(hub, conn) {
            return Ok(());
        }
        let command_id = submit.command_id.clone();
        let receipt = match hub.submit(&self.controller, submit) {
            Ok(receipt) => wire::receipt(&mut self.ids, receipt).map(Outbound::from),
            Err(HubError::Denied(error)) => {
                wire::receipt(&mut self.ids, wire::denial_receipt(&command_id, &error))
                    .map(Outbound::from)
            }
            Err(error) => {
                if involves_a_write(&error) {
                    return Err(error);
                }
                eprintln!(
                    "totum-daemon: comando {command_id} rifiutato dall'hub: {error}; la connessione del controller è chiusa"
                );
                self.close(hub, conn);
                return Ok(());
            }
        };
        match receipt {
            Ok(receipt) => {
                self.emit(hub, conn, receipt, Instant::now());
            }
            Err(error) => self.undeliverable(hub, conn, error),
        }
        Ok(())
    }

    /// Risponde a una consultazione con l'esito del comando, che appartiene
    /// soltanto a chi lo ha registrato.
    fn lookup(
        &mut self,
        hub: &mut Hub,
        conn: ConnId,
        lookup: CommandLookup,
    ) -> Result<(), HubError> {
        if !self.stream_open(hub, conn) {
            return Ok(());
        }
        let result = hub.lookup_for(&self.controller, &lookup.command_id);
        match wire::lookup(&mut self.ids, result) {
            Ok(message) => {
                self.emit(hub, conn, Outbound::from(message), Instant::now());
            }
            Err(error) => self.undeliverable(hub, conn, error),
        }
        Ok(())
    }

    /// Vero se la connessione ha uno stream aperto, come richiedono i comandi:
    /// viaggiano su uno stream aperto, dall'apertura alla chiusura. Una
    /// connessione sconosciuta — mai aperta, o già chiusa — non fa nulla; una
    /// senza stream aperto, per esempio dopo `resyncRequired`, viola la
    /// conversazione e si chiude.
    fn stream_open(&mut self, hub: &mut Hub, conn: ConnId) -> bool {
        match self.links.get(&conn) {
            None => false,
            Some(link) if link.stream.is_some() => true,
            Some(_) => {
                self.close(hub, conn);
                false
            }
        }
    }

    /// Spegne i messaggi sulla connessione e avanza il numero d'ordine delle
    /// consegne. I documenti che la traduzione ha saltato perché non
    /// consegnabili in un messaggio sono segnalati su standard error, senza
    /// contenuto. Falso se la connessione è stata chiusa.
    fn emit(&mut self, hub: &mut Hub, conn: ConnId, outbound: Outbound, now: Instant) -> bool {
        for skipped in &outbound.skipped {
            eprintln!(
                "totum-daemon: documento dello stream non consegnabile e saltato: {skipped}; la connessione resta aperta e il cursore avanza oltre"
            );
        }
        let count = outbound.deliveries;
        let frames = match frames(outbound.messages) {
            Ok(frames) => frames,
            Err(error) => {
                self.undeliverable(hub, conn, error);
                return false;
            }
        };
        if !self.send(hub, conn, frames) {
            return false;
        }
        if let Some(link) = self.links.get_mut(&conn) {
            link.seq += count;
            if count > 0 {
                link.delivered = now;
            }
        }
        true
    }

    /// Accoda i frame senza mai attendere: un canale pieno è un consumatore
    /// lento e chiude la connessione. Falso se la connessione è stata chiusa.
    fn send(&mut self, hub: &mut Hub, conn: ConnId, frames: Vec<Frame>) -> bool {
        let Some(outbound) = self.links.get(&conn).map(|link| link.outbound.clone()) else {
            return false;
        };
        for frame in frames {
            match outbound.try_send(frame) {
                Ok(()) => {}
                Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                    self.close(hub, conn);
                    return false;
                }
            }
        }
        true
    }

    /// Battito di uno stream che non consegna da [`HEARTBEAT_INTERVAL`].
    fn heartbeat(&mut self, hub: &mut Hub, conn: ConnId, stream: StreamId, now: Instant) {
        let Some(link) = self.links.get(&conn) else {
            return;
        };
        let silent = now.saturating_duration_since(link.delivered);
        let since_beat = link
            .beat
            .is_none_or(|beat| now.saturating_duration_since(beat) >= HEARTBEAT_INTERVAL);
        if silent < HEARTBEAT_INTERVAL || !since_beat {
            return;
        }
        match hub.heartbeat(stream) {
            Ok(beat) => {
                match wire::heartbeat(&mut self.ids, beat.cursor.as_ref(), beat.up_to_date)
                    .map(Outbound::from)
                {
                    Ok(outbound) => {
                        if self.emit(hub, conn, outbound, now)
                            && let Some(link) = self.links.get_mut(&conn)
                        {
                            link.beat = Some(now);
                        }
                    }
                    Err(error) => self.undeliverable(hub, conn, error),
                }
            }
            Err(HubError::Stream(StreamError::Closed(reason))) => {
                self.closed_by_journal(hub, conn, reason);
            }
            Err(error) => {
                eprintln!(
                    "totum-daemon: battito dello stream del controller non leggibile: {error}; la connessione è chiusa"
                );
                self.close(hub, conn);
            }
        }
    }

    /// Lo stream è stato chiuso dal journal o dai grant: al client si chiede
    /// uno snapshot nuovo con il motivo, senza correlazione, e lo stream non
    /// è più aperto. Una chiusura decisa da chi serve la connessione non gli
    /// dice nulla.
    fn closed_by_journal(&mut self, hub: &mut Hub, conn: ConnId, reason: CloseReason) {
        if wire::closed_reason(reason).is_none() {
            self.close(hub, conn);
            return;
        }
        match wire::resync(&mut self.ids, streaming_reason(reason), None) {
            Ok(message) => {
                if let Some(link) = self.links.get_mut(&conn) {
                    link.stream = None;
                }
                self.emit(hub, conn, Outbound::from(message), Instant::now());
            }
            Err(error) => self.undeliverable(hub, conn, error),
        }
    }

    /// Chiude la connessione: disconnette lo stream — il cursore resta valido
    /// per una riconnessione — e rilascia il canale in uscita, così il thread
    /// che scrive chiude il socket.
    fn close(&mut self, hub: &mut Hub, conn: ConnId) {
        if let Some(link) = self.links.remove(&conn)
            && let Some(stream) = link.stream
        {
            let _ = hub.disconnect(stream);
        }
    }

    /// Una lettura dell'hub per la connessione è fallita: nulla è stato
    /// scritto, l'hub non si blocca e la connessione si chiude.
    fn unreadable(
        &mut self,
        hub: &mut Hub,
        conn: ConnId,
        what: &str,
        error: HubError,
    ) -> Result<(), HubError> {
        eprintln!(
            "totum-daemon: {what} per il controller non leggibile: {error}; la connessione è chiusa"
        );
        self.close(hub, conn);
        Ok(())
    }

    /// Un messaggio dell'hub non si codifica nel contratto: non dovrebbe
    /// accadere, e la connessione si chiude invece di spedire qualcosa di
    /// incompleto.
    fn undeliverable(&mut self, hub: &mut Hub, conn: ConnId, error: WireError) {
        eprintln!(
            "totum-daemon: messaggio per il controller non codificabile: {error}; la connessione è chiusa"
        );
        self.close(hub, conn);
    }

    /// Stream aperto di una connessione.
    #[cfg(test)]
    fn stream_of(&self, conn: ConnId) -> Option<StreamId> {
        self.links.get(&conn).and_then(|link| link.stream)
    }
}

/// Il motivo di chiusura della libreria, come motivo di risincronizzazione.
fn streaming_reason(reason: CloseReason) -> streaming::ResyncReason {
    match reason {
        CloseReason::GrantsChanged => streaming::ResyncReason::GrantsChanged,
        CloseReason::EpochChanged => streaming::ResyncReason::EpochChanged,
        CloseReason::RetentionExpired => streaming::ResyncReason::RetentionExpired,
        CloseReason::ClientDisconnected => streaming::ResyncReason::InvalidCursor,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller_registry::ControllerGrants;
    use crate::hub::{HubAdapter, HubOptions};
    use crate::journal::Journal;
    use crate::platform;
    use crate::streaming::{Destination, StreamEvent, StreamEventId};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc::Receiver;
    use std::time::Duration;
    use totum_contract::envelope::{ApiSurface, Envelope};
    use totum_contract::error::ErrorCode;
    use totum_contract::ids::{CommandId, CorrelationId, RequestId, SessionId};
    use totum_contract::message::Body;
    use totum_contract::message::ControllerMessage;
    use totum_contract::surface_b::{
        CommandBody, CommandLookupOutcome, CommandState, RequestDescriptor, RequestKind,
        RequestState, RequestUpdate, ResyncReason, RiskBasis, RiskClass, StreamCursor,
        StructuredAction,
    };
    use totum_contract::{ADMIN_SURFACE_VERSION, decode};

    const DIGEST: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const ADMIN_EVENT: &str = r#"{"schemaVersion":1,"kind":"controllerChanged","controller":"local-test","change":"enabled","grantRevision":1}"#;

    /// Controller di prova e un controller registrato senza alcun grant, le
    /// cui decisioni sono negate.
    const LOCAL_TEST: &str = "local-test";
    const GRANTLESS: &str = "c-grantless";

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/controller-tests");
            std::fs::create_dir_all(&base).expect("directory di prova");
            let path = base.join(format!(
                "{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir(&path).expect("directory di prova");
            Scratch(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn skip_if_elevated() -> bool {
        let elevated = platform::is_elevated().expect("rilevamento dell'elevazione");
        if elevated {
            eprintln!("prova saltata: esecuzione elevata");
        }
        elevated
    }

    /// Un documento `requestUpdate` per lo stream, con l'identificativo dato.
    fn update(id: &str) -> totum_contract::Message {
        totum_contract::Message {
            envelope: Envelope::new(
                ApiSurface::Controller,
                ADMIN_SURFACE_VERSION,
                MessageId::new(id).expect("identificatore"),
                totum_contract::envelope::MessageType::RequestUpdate,
            ),
            body: Body::Controller(ControllerMessage::RequestUpdate(RequestUpdate {
                request: RequestDescriptor {
                    request_id: RequestId::new(id).expect("richiesta"),
                    session_id: SessionId::new("totum.session.1").expect("sessione"),
                    session_revision: 1,
                    kind: RequestKind::Approval,
                    action: StructuredAction {
                        description: "Run the synthetic test command".to_owned(),
                        digest: DIGEST.parse().expect("impronta"),
                    },
                    explanation: None,
                    expires_at_unix_ms: None,
                    risk: RiskClass::High,
                    risk_basis: RiskBasis::Absent,
                    reported_risk: None,
                },
                state: RequestState::Pending,
                revision: 1,
            })),
        }
    }

    /// Hub aperto su un journal con `documents` `requestUpdate` nello stream,
    /// intervallati da un evento dell'amministrazione ogni dieci.
    fn hub_with(scratch: &Scratch, documents: usize) -> Hub {
        let root = scratch.0.join("state");
        let verified = platform::prepare_root(&root).expect("radice verificata");
        let locked = platform::lock(verified).expect("lock della radice");
        let (mut journal, _) = Journal::open(locked.share()).expect("journal aperto");
        for index in 0..documents {
            let id = format!("evt.{index}");
            let payload = if index % 10 == 3 {
                ADMIN_EVENT.to_owned()
            } else {
                encode(&update(&id)).expect("documento codificabile")
            };
            let event = StreamEvent {
                event_id: StreamEventId::new(&id).expect("identificatore"),
                destination: Destination::hub(),
                project: None,
                payload,
            };
            streaming::publish(&mut journal, &event).expect("evento pubblicato");
        }
        let mut hub = Hub::open(journal, Vec::<HubAdapter>::new(), HubOptions::default())
            .expect("hub aperto");
        hub.register_controller(LOCAL_TEST, ControllerGrants::local_test())
            .expect("controller registrato");
        hub.register_controller(GRANTLESS, ControllerGrants::none())
            .expect("controller senza grant registrato");
        hub
    }

    fn conn(value: u64) -> ConnId {
        ConnId::new(value)
    }

    fn channel(capacity: usize) -> (SyncSender<Frame>, Receiver<Frame>) {
        std::sync::mpsc::sync_channel(capacity)
    }

    fn opening(cursor: Option<&str>) -> StreamOpen {
        StreamOpen {
            cursor: cursor.map(|token| StreamCursor::new(token).expect("cursore")),
        }
    }

    fn open(value: u64, link: SyncSender<Frame>, cursor: Option<&str>) -> Request {
        Request::Open {
            conn: conn(value),
            link,
            open: opening(cursor),
            request: MessageId::new("cli.open.1").expect("identificatore"),
        }
    }

    fn reopen(value: u64, cursor: Option<&str>) -> Request {
        Request::Stream {
            conn: conn(value),
            open: opening(cursor),
            request: MessageId::new("cli.open.2").expect("identificatore"),
        }
    }

    fn disconnect(value: u64) -> Request {
        Request::Disconnect { conn: conn(value) }
    }

    fn submit(value: u64, command: &str) -> Request {
        Request::Submit {
            conn: conn(value),
            submit: CommandSubmit {
                command_id: CommandId::new(command).expect("comando"),
                session_id: SessionId::new("totum.session.1").expect("sessione"),
                expires_at_unix_ms: None,
                command: CommandBody::Approve {
                    request_id: RequestId::new("req.one").expect("richiesta"),
                    request_revision: 1,
                    action_digest: DIGEST.parse().expect("impronta"),
                    confirmed: true,
                },
            },
        }
    }

    fn lookup(value: u64, command: &str) -> Request {
        Request::Lookup {
            conn: conn(value),
            lookup: CommandLookup {
                command_id: CommandId::new(command).expect("comando"),
            },
        }
    }

    /// Messaggi già accodati, nell'ordine. Non attende: il servizio accoda
    /// nell'istesso thread della prova.
    fn received(receiver: &Receiver<Frame>) -> Vec<totum_contract::Message> {
        let mut messages = Vec::new();
        while let Ok(frame) = receiver.try_recv() {
            messages.push(decode(&frame).expect("messaggio decodificabile"));
        }
        messages
    }

    /// Vero se il canale in uscita è stato rilasciato da chi lo teneva: vuoto
    /// e senza mittenti. L'attesa è limitata, così una prova non resta appesa.
    fn released(receiver: &Receiver<Frame>) -> bool {
        matches!(
            receiver.recv_timeout(Duration::from_secs(5)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        )
    }

    fn snapshot_of(
        message: &totum_contract::Message,
    ) -> &totum_contract::surface_b::StreamSnapshot {
        match &message.body {
            Body::Controller(ControllerMessage::StreamSnapshot(snapshot)) => snapshot,
            other => panic!("attesa una parte di snapshot: {other:?}"),
        }
    }

    fn receipt_of(message: &totum_contract::Message) -> &totum_contract::surface_b::CommandReceipt {
        match &message.body {
            Body::Controller(ControllerMessage::CommandReceipt(receipt)) => receipt,
            other => panic!("attesa una ricevuta: {other:?}"),
        }
    }

    #[test]
    fn an_open_answers_with_the_snapshot_correlated_to_the_stream_open() {
        if skip_if_elevated() {
            return;
        }
        let scratch = Scratch::new();
        let mut hub = hub_with(&scratch, 40);
        let mut service = Service::new(LOCAL_TEST);
        let (link, receiver) = channel(16);
        let now = Instant::now();
        service
            .serve(&mut hub, open(1, link, None), now)
            .expect("servito");
        assert_eq!(service.connections(), 1);
        assert!(service.has_streams());
        // Quaranta eventi, quattro dei quali dell'amministrazione: trentasei
        // documenti in due parti, tutte correlate allo `streamOpen`.
        let messages = received(&receiver);
        assert_eq!(messages.len(), 2, "{messages:?}");
        for message in &messages {
            assert_eq!(
                message
                    .envelope
                    .correlation_id
                    .as_ref()
                    .map(CorrelationId::as_str),
                Some("cli.open.1")
            );
        }
        assert!(!snapshot_of(&messages[0]).is_final);
        assert!(snapshot_of(&messages[0]).cursor.is_none());
        assert!(snapshot_of(&messages[1]).is_final);
        let cursor = snapshot_of(&messages[1])
            .cursor
            .as_ref()
            .map(StreamCursor::as_str)
            .expect("cursore")
            .to_owned();
        assert_eq!(snapshot_of(&messages[0]).events.len(), 32);
        assert_eq!(snapshot_of(&messages[1]).events.len(), 4);
        assert_eq!(
            snapshot_of(&messages[1]).events[0]
                .envelope
                .message_id
                .as_str(),
            "evt.36",
            "l'ordine del journal è conservato e gli eventi dell'amministrazione sono saltati"
        );

        // Una connessione nuova riprende dal cursore: `streamResumed` correlato
        // al suo `streamOpen`, aggiornato, e nessuna consegna in ritardo.
        let (link, receiver) = channel(16);
        service
            .serve(&mut hub, open(2, link, Some(&cursor)), now)
            .expect("servito");
        let messages = received(&receiver);
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(
            messages[0]
                .envelope
                .correlation_id
                .as_ref()
                .map(CorrelationId::as_str),
            Some("cli.open.1")
        );
        match &messages[0].body {
            Body::Controller(ControllerMessage::StreamResumed(resumed)) => {
                assert_eq!(resumed.cursor.as_str(), cursor);
                assert!(resumed.up_to_date);
            }
            other => panic!("atteso streamResumed: {other:?}"),
        }
        assert_eq!(service.connections(), 2);
    }

    #[test]
    fn a_second_stream_open_while_a_stream_is_open_closes_the_connection() {
        if skip_if_elevated() {
            return;
        }
        let scratch = Scratch::new();
        let mut hub = hub_with(&scratch, 0);
        let mut service = Service::new(LOCAL_TEST);
        let (link, receiver) = channel(16);
        let now = Instant::now();
        service
            .serve(&mut hub, open(1, link, None), now)
            .expect("servito");
        assert_eq!(received(&receiver).len(), 1);
        let stream = service.stream_of(conn(1)).expect("stream aperto");

        // Finché lo stream è aperto, un altro `streamOpen` è una violazione.
        service
            .serve(&mut hub, reopen(1, None), now)
            .expect("servito");
        assert_eq!(service.connections(), 0, "la connessione è chiusa");
        assert!(!service.has_streams());
        assert!(released(&receiver), "nessuna risposta e canale rilasciato");
        assert!(matches!(
            hub.poll(stream, 1),
            Err(HubError::Stream(StreamError::Closed(
                CloseReason::ClientDisconnected
            )))
        ));

        // Le richieste di una connessione chiusa non fanno nulla.
        for request in [
            reopen(1, None),
            submit(1, "cmd.gone"),
            lookup(1, "cmd.gone"),
            disconnect(1),
        ] {
            service.serve(&mut hub, request, now).expect("servito");
        }
        assert_eq!(service.connections(), 0);
    }

    #[test]
    fn an_unknown_cursor_is_a_correlated_resync_and_the_connection_can_reopen() {
        if skip_if_elevated() {
            return;
        }
        let scratch = Scratch::new();
        let mut hub = hub_with(&scratch, 2);
        let mut service = Service::new(LOCAL_TEST);
        let (link, receiver) = channel(16);
        let now = Instant::now();
        service
            .serve(&mut hub, open(1, link, Some("cdeadbeef")), now)
            .expect("servito");
        assert_eq!(service.connections(), 1, "la connessione resta aperta");
        assert!(!service.has_streams(), "ma nessuno stream è aperto");
        let messages = received(&receiver);
        assert_eq!(messages.len(), 1);
        assert_eq!(
            messages[0]
                .envelope
                .correlation_id
                .as_ref()
                .map(CorrelationId::as_str),
            Some("cli.open.1")
        );
        assert!(matches!(
            &messages[0].body,
            Body::Controller(ControllerMessage::ResyncRequired(resync))
                if resync.reason == ResyncReason::InvalidCursor
        ));

        // Dopo `resyncRequired` la stessa connessione apre uno snapshot nuovo.
        service
            .serve(&mut hub, reopen(1, None), now)
            .expect("servito");
        assert!(service.has_streams());
        let messages = received(&receiver);
        assert_eq!(messages.len(), 1);
        assert_eq!(
            messages[0]
                .envelope
                .correlation_id
                .as_ref()
                .map(CorrelationId::as_str),
            Some("cli.open.2"),
            "la riapertura risponde al suo streamOpen"
        );
        assert_eq!(snapshot_of(&messages[0]).events.len(), 2);
    }

    #[test]
    fn a_disconnect_closes_the_stream_and_keeps_the_cursor_valid() {
        if skip_if_elevated() {
            return;
        }
        let scratch = Scratch::new();
        let mut hub = hub_with(&scratch, 1);
        let mut service = Service::new(LOCAL_TEST);
        let (link, receiver) = channel(16);
        let now = Instant::now();
        service
            .serve(&mut hub, open(1, link, None), now)
            .expect("servito");
        let messages = received(&receiver);
        let cursor = snapshot_of(&messages[0]).cursor.clone().expect("cursore");
        let stream = service.stream_of(conn(1)).expect("stream aperto");

        service
            .serve(&mut hub, disconnect(1), now)
            .expect("servito");
        assert_eq!(service.connections(), 0);
        assert!(!service.has_streams());
        assert!(released(&receiver), "il canale in uscita è rilasciato");
        // Lo stream della connessione chiusa non consegna più nulla.
        assert!(matches!(
            hub.poll(stream, 1),
            Err(HubError::Stream(StreamError::Closed(
                CloseReason::ClientDisconnected
            )))
        ));
        // Il cursore di quello stream resta valido per chi riconnette.
        assert!(matches!(
            hub.resume(LOCAL_TEST, &streaming::Cursor::from_token(cursor.as_str())),
            Ok(streaming::Resume::Resumed { .. })
        ));
    }

    #[test]
    fn a_command_gets_the_receipt_of_the_hub_without_closing_the_connection() {
        if skip_if_elevated() {
            return;
        }
        let scratch = Scratch::new();
        let mut hub = hub_with(&scratch, 0);
        let mut service = Service::new(LOCAL_TEST);
        let (link, receiver) = channel(16);
        let now = Instant::now();
        // Senza un'apertura un comando non ha una connessione nota.
        service
            .serve(&mut hub, submit(7, "cmd.early"), now)
            .expect("servito");
        assert_eq!(service.connections(), 0);

        service
            .serve(&mut hub, open(1, link, None), now)
            .expect("servito");
        assert_eq!(received(&receiver).len(), 1);

        // Una richiesta che l'hub non conosce è una ricevuta `rejected`
        // riprovabile, com'è nel nucleo dell'hub: non è un errore del canale.
        service
            .serve(&mut hub, submit(1, "cmd.one"), now)
            .expect("servito");
        let messages = received(&receiver);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].envelope.correlation_id, None);
        let receipt = receipt_of(&messages[0]);
        assert_eq!(receipt.command_id.as_str(), "cmd.one");
        assert_eq!(receipt.state, CommandState::Rejected);
        assert_eq!(
            receipt.error.as_ref().map(|error| error.code),
            Some(ErrorCode::TargetUnavailable)
        );
        assert_eq!(
            service.connections(),
            1,
            "una ricevuta non chiude la connessione"
        );

        // Lo stesso `commandId` ripresentato è rifiutato allo stesso modo: un
        // rifiuto deciso dal nucleo non si registra e non si consegna due volte.
        service
            .serve(&mut hub, submit(1, "cmd.one"), now)
            .expect("servito");
        assert_eq!(received(&receiver).len(), 1);
    }

    #[test]
    fn a_command_without_an_open_stream_closes_the_connection() {
        if skip_if_elevated() {
            return;
        }
        // Dopo un `resyncRequired` lo stream non è aperto: finché il client
        // non riapre, un comando o una consultazione violano la conversazione.
        let scratch = Scratch::new();
        let mut hub = hub_with(&scratch, 0);
        let mut service = Service::new(LOCAL_TEST);
        let now = Instant::now();
        let (link, receiver) = channel(16);
        service
            .serve(&mut hub, open(1, link, Some("cdeadbeef")), now)
            .expect("servito");
        assert_eq!(received(&receiver).len(), 1, "il resync");
        assert!(!service.has_streams());
        service
            .serve(&mut hub, lookup(1, "cmd.one"), now)
            .expect("servito");
        assert_eq!(
            service.connections(),
            0,
            "la consultazione senza stream aperto chiude la connessione"
        );
        assert!(
            received(&receiver).is_empty(),
            "nessuna risposta alla violazione"
        );

        let (link, receiver) = channel(16);
        service
            .serve(&mut hub, open(2, link, Some("cdeadbeef")), now)
            .expect("servito");
        assert_eq!(received(&receiver).len(), 1, "il resync");
        service
            .serve(&mut hub, submit(2, "cmd.two"), now)
            .expect("servito");
        assert_eq!(
            service.connections(),
            0,
            "il comando senza stream aperto chiude la connessione"
        );
        assert!(
            received(&receiver).is_empty(),
            "nessuna risposta alla violazione"
        );
    }

    #[test]
    fn a_denied_decision_is_a_receipt_with_the_refusal_code() {
        if skip_if_elevated() {
            return;
        }
        // Il controller senza grant è registrato nell'hub: la sua decisione è
        // negata prima di ogni altra informazione e diventa una ricevuta.
        let scratch = Scratch::new();
        let mut hub = hub_with(&scratch, 2);
        let mut service = Service::new(GRANTLESS);
        let (link, receiver) = channel(16);
        let now = Instant::now();
        service
            .serve(&mut hub, open(1, link, None), now)
            .expect("servito");
        let messages = received(&receiver);
        assert!(
            snapshot_of(&messages[0]).events.is_empty(),
            "senza grant non si vede nulla"
        );

        service
            .serve(&mut hub, submit(1, "cmd.denied"), now)
            .expect("servito");
        let messages = received(&receiver);
        assert_eq!(messages.len(), 1);
        let receipt = receipt_of(&messages[0]);
        assert_eq!(receipt.command_id.as_str(), "cmd.denied");
        assert_eq!(receipt.state, CommandState::Rejected);
        let error = receipt.error.as_ref().expect("errore del rifiuto");
        assert_eq!(error.code, ErrorCode::PermissionDenied);
        assert!(!error.retryable);
        assert_eq!(error.detail.as_deref(), Some("sessionNotGranted"));
        assert_eq!(
            service.connections(),
            1,
            "un rifiuto non chiude la connessione"
        );
    }

    #[test]
    fn a_slow_consumer_is_disconnected_instead_of_blocking_the_hub() {
        if skip_if_elevated() {
            return;
        }
        // Quaranta documenti sono due parti; il canale tiene un frame solo.
        let scratch = Scratch::new();
        let mut hub = hub_with(&scratch, 40);
        let mut service = Service::new(LOCAL_TEST);
        let (link, receiver) = channel(1);
        let now = Instant::now();
        service
            .serve(&mut hub, open(1, link, None), now)
            .expect("servito");
        assert_eq!(
            service.connections(),
            0,
            "il canale pieno chiude la connessione"
        );
        assert!(!service.has_streams());
        let messages = received(&receiver);
        assert_eq!(messages.len(), 1, "resta il solo primo frame");
        assert!(!snapshot_of(&messages[0]).is_final, "è la prima parte");
        assert!(released(&receiver), "il canale è rilasciato");
        // L'hub resta integro e serve una connessione nuova.
        let (link, receiver) = channel(16);
        service
            .serve(&mut hub, open(2, link, None), now)
            .expect("servito");
        assert_eq!(received(&receiver).len(), 2);
    }

    #[test]
    fn a_poll_beats_after_the_interval_and_repeats_the_last_cursor() {
        if skip_if_elevated() {
            return;
        }
        let scratch = Scratch::new();
        let mut hub = hub_with(&scratch, 1);
        let mut service = Service::new(LOCAL_TEST);
        let (link, receiver) = channel(16);
        let start = Instant::now();
        service
            .serve(&mut hub, open(1, link, None), start)
            .expect("servito");
        let messages = received(&receiver);
        let cursor = snapshot_of(&messages[0])
            .cursor
            .as_ref()
            .map(StreamCursor::as_str)
            .expect("cursore")
            .to_owned();

        // Prima dell'intervallo nessun battito e nessuna consegna.
        assert!(!service.poll(&mut hub, start + HEARTBEAT_INTERVAL / 2));
        assert!(
            received(&receiver).is_empty(),
            "nessun battito prima dell'intervallo"
        );

        // All'intervallo senza consegne arriva il battito, con l'ultimo cursore
        // consegnato e la dichiarazione di silenzio.
        let beat_at = start + HEARTBEAT_INTERVAL;
        assert!(!service.poll(&mut hub, beat_at));
        let beats = received(&receiver);
        assert_eq!(beats.len(), 1);
        assert_eq!(
            beats[0].message_type(),
            totum_contract::envelope::MessageType::Heartbeat
        );
        assert_eq!(beats[0].envelope.correlation_id, None);
        match &beats[0].body {
            Body::Controller(ControllerMessage::Heartbeat(beat)) => {
                assert_eq!(
                    beat.cursor.as_ref().map(StreamCursor::as_str),
                    Some(cursor.as_str())
                );
                assert!(beat.up_to_date);
            }
            other => panic!("atteso un battito: {other:?}"),
        }

        // Non si ripete finché non passa di nuovo l'intervallo, poi sì.
        assert!(!service.poll(&mut hub, beat_at + Duration::from_secs(1)));
        assert!(received(&receiver).is_empty());
        assert!(!service.poll(&mut hub, beat_at + HEARTBEAT_INTERVAL));
        assert_eq!(received(&receiver).len(), 1);
    }

    #[test]
    fn a_lookup_answers_with_the_outcome_of_the_command() {
        if skip_if_elevated() {
            return;
        }
        let scratch = Scratch::new();
        let mut hub = hub_with(&scratch, 0);
        let mut service = Service::new(LOCAL_TEST);
        let (link, receiver) = channel(16);
        let now = Instant::now();
        service
            .serve(&mut hub, open(1, link, None), now)
            .expect("servito");
        assert_eq!(received(&receiver).len(), 1);

        // Una ricevuta di rifiuto decisa dal nucleo non registra il comando:
        // la consultazione lo trova assente, come uno mai esistito.
        service
            .serve(&mut hub, lookup(1, "cmd.none"), now)
            .expect("servito");
        let messages = received(&receiver);
        assert_eq!(messages.len(), 1);
        assert_eq!(
            messages[0].message_type(),
            totum_contract::envelope::MessageType::CommandLookupResult
        );
        assert_eq!(messages[0].envelope.correlation_id, None);
        match &messages[0].body {
            Body::Controller(ControllerMessage::CommandLookupResult(result)) => {
                assert_eq!(result.command_id.as_str(), "cmd.none");
                assert!(matches!(result.result, CommandLookupOutcome::NotFound));
            }
            other => panic!("atteso l'esito di una consultazione: {other:?}"),
        }
    }
}
