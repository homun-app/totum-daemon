//! Traduzione fra i tipi della libreria e i messaggi della superficie B
//! (M3.2, AD-032).
//!
//! Le funzioni sono pure: ricevono snapshot, riprese, consegne e battiti di
//! [`crate::streaming`], rifiuti di [`crate::authz`] ed esiti di
//! [`crate::command_dispatch`], e restituiscono i messaggi tipizzati del
//! contratto. Nessun thread, canale o I/O: chi le usa è il thread dell'hub
//! ([`super::service`]), che li codifica e li accoda.
//!
//! Regole della traduzione:
//!
//! - ogni messaggio dell'hub ha un identificativo nuovo (`totum.<tipo>.<n>`);
//! - `streamSnapshot` e `streamResumed` rispondono allo `streamOpen` e portano
//!   la sua correlazione; `resyncRequired` la porta quando risponde e non la
//!   porta quando arriva a uno stream aperto; consegne, battiti, ricevute ed
//!   esiti delle consultazioni non sono risposte e non la portano;
//! - uno snapshot è diviso in parti di al più [`MAX_SNAPSHOT_EVENTS`] documenti,
//!   ognuna entro [`MAX_MESSAGE_BYTES`] una volta codificata, parte finale
//!   compresa: un documento che farebbe eccedere la parte apre la seguente, e
//!   la sola parte finale porta `final` vero e il cursore — che occupano più
//!   spazio, quindi quando i documenti restanti ci stanno soltanto in una
//!   parte non finale la parte finale è vuota;
//! - un documento che da solo, con il suo involucro, supera
//!   [`MAX_MESSAGE_BYTES`] non sta in nessuna parte né in una
//!   `streamDelivery`: si salta invece di chiudere la connessione, è segnalato
//!   in [`Outbound::skipped`] senza alcun contenuto e non consuma un numero di
//!   `seq`; il cursore è quello della libreria, che è già oltre;
//! - un evento del flusso il cui contenuto non è un `sessionUpdate` o un
//!   `requestUpdate` — per esempio un `controllerChanged` dell'amministrazione,
//!   che ha destinazione `hub` ed è quindi coperto dal grant — non è un
//!   documento della superficie B e non si consegna: si salta senza consumare
//!   un numero di `seq`;
//! - un rifiuto dell'autorizzazione diventa una ricevuta `rejected`:
//!   `confirmationRequired`, riprovabile, per la conferma mancante e
//!   `permissionDenied`, non riprovabile, per ogni altro rifiuto, con il solo
//!   nome della variante come dettaglio;
//! - l'elenco dei progetti (N3, AD-059) risponde al `listProjects` con la sua
//!   correlazione e non è una consegna: l'hub lo compone già entro un
//!   messaggio.

use totum_contract::envelope::{ApiSurface, Envelope, MessageType};
use totum_contract::error::{EncodeError, ErrorCode, ProtocolError};
use totum_contract::ids::{CommandId, CorrelationId, InvalidValue, MessageId};
use totum_contract::limits::{MAX_MESSAGE_BYTES, MAX_SNAPSHOT_EVENTS};
use totum_contract::message::{Body, ControllerMessage, Message};
use totum_contract::surface_b::{
    CommandLookupResult, CommandReceipt, CommandState, Heartbeat, ProjectList, ResyncReason,
    ResyncRequired, StreamCursor, StreamDelivery, StreamResumed, StreamSnapshot,
};
use totum_contract::version::ADMIN_SURFACE_VERSION;
use totum_contract::{decode, encode};

use crate::authz::AuthzError;
use crate::streaming::{self, CloseReason, Cursor, Delivery, StreamEvent};

/// Identificatori dei messaggi dell'hub, univoci nell'istanza dell'endpoint.
#[derive(Debug, Default)]
pub(crate) struct Ids(u64);

impl Ids {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn next(&mut self, kind: &str) -> Result<MessageId, InvalidValue> {
        self.0 = self.0.wrapping_add(1);
        MessageId::new(format!("totum.{kind}.{}", self.0))
    }

    /// L'identificativo che [`Self::next`] darebbe, senza consumarlo: serve a
    /// misurare una parte prima di decidere se si emette.
    fn peek(&self, kind: &str) -> Result<MessageId, InvalidValue> {
        MessageId::new(format!("totum.{kind}.{}", self.0.wrapping_add(1)))
    }
}

/// Guasto della traduzione: un identificatore o un cursore fuori formato, o un
/// messaggio che il contratto non codifica. Non dovrebbe verificarsi per
/// messaggi prodotti dall'hub: chi chiama chiude la connessione.
#[derive(Debug)]
pub(crate) enum WireError {
    Identifier(InvalidValue),
    Encode(EncodeError),
}

impl From<InvalidValue> for WireError {
    fn from(error: InvalidValue) -> Self {
        Self::Identifier(error)
    }
}

impl From<EncodeError> for WireError {
    fn from(error: EncodeError) -> Self {
        Self::Encode(error)
    }
}

impl std::fmt::Display for WireError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Identifier(error) => write!(formatter, "identificatore non valido: {error}"),
            Self::Encode(error) => write!(formatter, "codifica del documento fallita: {error}"),
        }
    }
}

fn correlation(request: &MessageId) -> Result<CorrelationId, WireError> {
    Ok(CorrelationId::new(request.as_str())?)
}

fn cursor(token: &str) -> Result<StreamCursor, WireError> {
    Ok(StreamCursor::new(token)?)
}

fn message(
    id: MessageId,
    message_type: MessageType,
    correlation: Option<&CorrelationId>,
    body: ControllerMessage,
) -> Message {
    let mut envelope = Envelope::new(
        ApiSurface::Controller,
        ADMIN_SURFACE_VERSION,
        id,
        message_type,
    );
    envelope.correlation_id = correlation.cloned();
    Message {
        envelope,
        body: Body::Controller(body),
    }
}

/// Byte del messaggio una volta codificato, anche oltre il limite del
/// contratto: `encode` rifiuta un messaggio troppo grande, ma ne riporta la
/// dimensione, che è ciò che serve per decidere come dividere e cosa saltare.
fn encoded_len(message: &Message) -> Result<usize, EncodeError> {
    match encode(message) {
        Ok(text) => Ok(text.len()),
        Err(EncodeError::TooLarge { found, .. }) => Ok(found),
        Err(error) => Err(error),
    }
}

/// Byte della parte di snapshot che conterrebbe i documenti indicati: la
/// misura della parte che si emetterebbe, non una stima del suo involucro.
fn part_bytes<'a>(
    id: &MessageId,
    events: impl IntoIterator<Item = &'a Message>,
    correlation: &CorrelationId,
    is_final: bool,
    cursor: Option<&StreamCursor>,
) -> Result<usize, EncodeError> {
    let events = events.into_iter().cloned().collect();
    encoded_len(&snapshot_message(
        id.clone(),
        events,
        correlation,
        is_final,
        cursor.cloned(),
    ))
}

/// Messaggi prodotti da una traduzione, nell'ordine in cui vanno spediti, e
/// quante sono consegne: il numero d'ordine dello stream avanza soltanto di
/// quelle. `skipped` elenca i documenti che la traduzione ha saltato perché
/// non consegnabili in un messaggio.
#[derive(Debug, Default)]
pub(crate) struct Outbound {
    pub(crate) messages: Vec<Message>,
    pub(crate) deliveries: u64,
    pub(crate) skipped: Vec<Skipped>,
}

impl Outbound {
    fn push(&mut self, message: Message, delivery: bool) {
        if delivery {
            self.deliveries += 1;
        }
        self.messages.push(message);
    }
}

impl From<Message> for Outbound {
    fn from(message: Message) -> Self {
        Self {
            messages: vec![message],
            deliveries: 0,
            skipped: Vec::new(),
        }
    }
}

/// Documento dello stream che da solo, con il suo involucro, non sta in un
/// messaggio e quindi non è stato consegnato: tipo, identificativo
/// dell'evento e dimensioni. Non porta alcun contenuto del documento, così
/// la riga che ne nasce può andare su standard error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Skipped {
    /// Tipo del documento, come sulla rete.
    pub(crate) kind: &'static str,
    /// Identificativo dell'evento del flusso che lo porta.
    pub(crate) event_id: String,
    /// Byte del messaggio che lo conterrebbe da solo.
    pub(crate) bytes: usize,
    /// Limite superato.
    pub(crate) limit: usize,
}

impl std::fmt::Display for Skipped {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} {}, {} byte contro il limite di {}",
            self.kind, self.event_id, self.bytes, self.limit
        )
    }
}

/// Ricevuta di un rifiuto dell'autorizzazione (M3.2): due soli codici, con il
/// nome della variante come dettaglio e nessun'altra informazione.
pub(crate) fn denial_receipt(command_id: &CommandId, error: &AuthzError) -> CommandReceipt {
    let (code, detail) = match error {
        AuthzError::ConfirmationRequired => {
            (ErrorCode::ConfirmationRequired, "confirmationRequired")
        }
        AuthzError::UnverifiedProvenance(_) => {
            (ErrorCode::PermissionDenied, "unverifiedProvenance")
        }
        AuthzError::Suspended { .. } => (ErrorCode::PermissionDenied, "suspended"),
        AuthzError::SessionNotGranted => (ErrorCode::PermissionDenied, "sessionNotGranted"),
        AuthzError::ProjectNotGranted => (ErrorCode::PermissionDenied, "projectNotGranted"),
        AuthzError::ActionNotGranted => (ErrorCode::PermissionDenied, "actionNotGranted"),
        AuthzError::KindNotGranted(_) => (ErrorCode::PermissionDenied, "kindNotGranted"),
        AuthzError::ClassAboveGrant { .. } => (ErrorCode::PermissionDenied, "classAboveGrant"),
    };
    let retryable = code == ErrorCode::ConfirmationRequired;
    CommandReceipt {
        command_id: command_id.clone(),
        state: CommandState::Rejected,
        outcome: None,
        error: Some(ProtocolError::new(code, retryable).with_detail(detail)),
        // Un rifiuto non è uno stato finale: la ricevuta non nomina sessioni.
        session_id: None,
    }
}

/// Ricevuta di un comando sul filo, come la produce l'hub o
/// [`denial_receipt`].
pub(crate) fn receipt(ids: &mut Ids, receipt: CommandReceipt) -> Result<Message, WireError> {
    Ok(message(
        ids.next("receipt")?,
        MessageType::CommandReceipt,
        None,
        ControllerMessage::CommandReceipt(receipt),
    ))
}

/// L'elenco dei progetti che risponde a un `listProjects` (N3, AD-059),
/// correlato alla richiesta: identificativi ed etichette, mai percorsi.
pub(crate) fn project_list(
    ids: &mut Ids,
    list: ProjectList,
    request: &MessageId,
) -> Result<Message, WireError> {
    Ok(message(
        ids.next("list")?,
        MessageType::ProjectList,
        Some(&correlation(request)?),
        ControllerMessage::ProjectList(list),
    ))
}

/// Esito di una consultazione sul filo.
pub(crate) fn lookup(ids: &mut Ids, result: CommandLookupResult) -> Result<Message, WireError> {
    Ok(message(
        ids.next("lookup")?,
        MessageType::CommandLookupResult,
        None,
        ControllerMessage::CommandLookupResult(result),
    ))
}

/// Il documento della superficie B che l'evento porta, se è un `sessionUpdate`
/// o un `requestUpdate`: `None` per ogni altro contenuto, che sulla rete non
/// esiste come documento incorporabile.
pub(crate) fn stream_document(event: &StreamEvent) -> Option<Message> {
    let document = decode(event.payload.as_bytes()).ok()?;
    document
        .message_type()
        .is_stream_document()
        .then_some(document)
}

fn snapshot_message(
    id: MessageId,
    events: Vec<Message>,
    correlation: &CorrelationId,
    is_final: bool,
    cursor: Option<StreamCursor>,
) -> Message {
    message(
        id,
        MessageType::StreamSnapshot,
        Some(correlation),
        ControllerMessage::StreamSnapshot(StreamSnapshot {
            events,
            is_final,
            cursor,
        }),
    )
}

/// Parti di uno snapshot, tutte correlate allo `streamOpen`: al più
/// [`MAX_SNAPSHOT_EVENTS`] documenti per parte, ognuna entro
/// [`MAX_MESSAGE_BYTES`] una volta codificata — la parte finale compresa — e
/// il cursore soltanto nell'ultima, che è anche l'unica con `final` vero. Uno
/// snapshot senza documenti è una sola parte finale vuota. Un documento che
/// da solo non sta in una parte si salta ed è segnalato in
/// [`Outbound::skipped`]. Le parti non sono consegne: il numero d'ordine dello
/// stream resta a uno.
pub(crate) fn snapshot(
    ids: &mut Ids,
    events: &[StreamEvent],
    snapshot_cursor: &Cursor,
    request: &MessageId,
) -> Result<Outbound, WireError> {
    split(ids, events, snapshot_cursor, request, MAX_MESSAGE_BYTES)
}

/// Lo stesso algoritmo di [`snapshot`], con il limite come parametro: la
/// produzione usa quello del contratto e le prove uno più piccolo, perché un
/// documento valido non lo raggiunge da solo.
fn split(
    ids: &mut Ids,
    events: &[StreamEvent],
    snapshot_cursor: &Cursor,
    request: &MessageId,
    limit: usize,
) -> Result<Outbound, WireError> {
    let correlation = correlation(request)?;
    let cursor = cursor(snapshot_cursor.as_str())?;
    let mut parts = Vec::new();
    let mut skipped = Vec::new();
    let mut batch: Vec<Message> = Vec::new();
    let mut id = ids.next("snapshot")?;
    for event in events {
        let Some(document) = stream_document(event) else {
            continue;
        };
        // Il documento apre una parte nuova quando la corrente è vuota o
        // piena, o quando lui la farebbe eccedere. In quel caso si misura da
        // solo, con l'identificativo della parte che aprirebbe: se non ci sta
        // non sta in nessuna — la finale porta anche `final` e il cursore — e
        // si salta, senza chiudere la connessione e senza toccare la parte in
        // corso. Il cursore dello snapshot è comunque oltre.
        let opens_next_part = batch.is_empty()
            || batch.len() == MAX_SNAPSHOT_EVENTS
            || part_bytes(
                &id,
                batch.iter().chain(std::iter::once(&document)),
                &correlation,
                false,
                None,
            )? > limit;
        if opens_next_part {
            let next_part = if batch.is_empty() {
                id.clone()
            } else {
                ids.peek("snapshot")?
            };
            let bytes = part_bytes(
                &next_part,
                std::iter::once(&document),
                &correlation,
                false,
                None,
            )?;
            if bytes > limit {
                skipped.push(Skipped {
                    kind: document.message_type().wire_name(),
                    event_id: event.event_id.as_str().to_owned(),
                    bytes,
                    limit,
                });
                continue;
            }
        }
        // La parte piena, o che il documento farebbe eccedere, si chiude qui:
        // il documento apre la seguente.
        if !batch.is_empty() && opens_next_part {
            parts.push(snapshot_message(
                id,
                std::mem::take(&mut batch),
                &correlation,
                false,
                None,
            ));
            id = ids.next("snapshot")?;
        }
        batch.push(document);
    }
    // La parte finale porta `final` e il cursore, che occupano più di una
    // parte non finale con gli stessi documenti: se non ci sta, i documenti
    // escono in una parte non finale e la parte finale resta vuota, con il
    // cursore. Così la parte finale si codifica sempre.
    let closing = snapshot_message(
        id.clone(),
        batch.clone(),
        &correlation,
        true,
        Some(cursor.clone()),
    );
    if !batch.is_empty() && encoded_len(&closing)? > limit {
        parts.push(snapshot_message(id, batch, &correlation, false, None));
        id = ids.next("snapshot")?;
        parts.push(snapshot_message(
            id,
            Vec::new(),
            &correlation,
            true,
            Some(cursor),
        ));
    } else {
        parts.push(closing);
    }
    Ok(Outbound {
        messages: parts,
        deliveries: 0,
        skipped,
    })
}

/// Una `streamDelivery` per ogni consegna che porta un documento della
/// superficie B, numerate da `first_seq`. Un documento che da solo non sta in
/// una consegna si salta ed è segnalato in [`Outbound::skipped`], senza
/// consumare un numero d'ordine.
fn push_deliveries(
    ids: &mut Ids,
    outbound: &mut Outbound,
    deliveries: &[Delivery],
    first_seq: u64,
    limit: usize,
) -> Result<(), WireError> {
    let mut seq = first_seq;
    for delivery in deliveries {
        let Some(document) = stream_document(&delivery.event) else {
            continue;
        };
        let kind = document.message_type().wire_name();
        let message = message(
            ids.next("delivery")?,
            MessageType::StreamDelivery,
            None,
            ControllerMessage::StreamDelivery(StreamDelivery {
                seq,
                cursor: cursor(delivery.cursor.as_str())?,
                message: Box::new(document),
            }),
        );
        let bytes = encoded_len(&message)?;
        if bytes > limit {
            // Lo stream della libreria è già oltre: il cursore di questa
            // consegna arriva al client con la consegna o il battito seguenti.
            outbound.skipped.push(Skipped {
                kind,
                event_id: delivery.event.event_id.as_str().to_owned(),
                bytes,
                limit,
            });
            continue;
        }
        outbound.push(message, true);
        seq += 1;
    }
    Ok(())
}

/// Risposta a uno `streamOpen` con un cursore valido: `streamResumed`
/// correlato, poi una `streamDelivery` per ogni consegna della ripresa. `seq`
/// è il numero progressivo delle consegne su questo stream e conta soltanto
/// i documenti consegnati. Un documento che da solo non sta in una consegna si
/// salta, come nelle consegne dal vivo.
pub(crate) fn resumed(
    ids: &mut Ids,
    stream_cursor: &Cursor,
    deliveries: &[Delivery],
    up_to_date: bool,
    request: &MessageId,
    first_seq: u64,
) -> Result<Outbound, WireError> {
    resume(
        ids,
        stream_cursor,
        deliveries,
        up_to_date,
        request,
        first_seq,
        MAX_MESSAGE_BYTES,
    )
}

/// Lo stesso algoritmo di [`resumed`], con il limite come parametro.
fn resume(
    ids: &mut Ids,
    stream_cursor: &Cursor,
    deliveries: &[Delivery],
    up_to_date: bool,
    request: &MessageId,
    first_seq: u64,
    limit: usize,
) -> Result<Outbound, WireError> {
    let mut outbound = Outbound::default();
    outbound.push(
        message(
            ids.next("resumed")?,
            MessageType::StreamResumed,
            Some(&correlation(request)?),
            ControllerMessage::StreamResumed(StreamResumed {
                cursor: cursor(stream_cursor.as_str())?,
                up_to_date,
            }),
        ),
        false,
    );
    push_deliveries(ids, &mut outbound, deliveries, first_seq, limit)?;
    Ok(outbound)
}

/// Consegne spontanee di un giro di `poll`: una `streamDelivery` per ogni
/// evento che porta un documento della superficie B, numerate da `first_seq`.
/// Un documento che da solo non sta in una consegna si salta ed è segnalato in
/// [`Outbound::skipped`].
pub(crate) fn deliveries(
    ids: &mut Ids,
    deliveries: &[Delivery],
    first_seq: u64,
) -> Result<Outbound, WireError> {
    deliver(ids, deliveries, first_seq, MAX_MESSAGE_BYTES)
}

/// Lo stesso algoritmo di [`deliveries`], con il limite come parametro.
fn deliver(
    ids: &mut Ids,
    deliveries: &[Delivery],
    first_seq: u64,
    limit: usize,
) -> Result<Outbound, WireError> {
    let mut outbound = Outbound::default();
    push_deliveries(ids, &mut outbound, deliveries, first_seq, limit)?;
    Ok(outbound)
}

/// Battito di uno stream: ripete l'ultimo cursore consegnato e dichiara il
/// silenzio.
pub(crate) fn heartbeat(
    ids: &mut Ids,
    stream_cursor: Option<&Cursor>,
    up_to_date: bool,
) -> Result<Message, WireError> {
    let cursor = match stream_cursor {
        Some(stream_cursor) => Some(cursor(stream_cursor.as_str())?),
        None => None,
    };
    Ok(message(
        ids.next("heartbeat")?,
        MessageType::Heartbeat,
        None,
        ControllerMessage::Heartbeat(Heartbeat { cursor, up_to_date }),
    ))
}

/// Richiesta di risincronizzazione: correlata quando risponde a uno
/// `streamOpen`, senza correlazione quando arriva a uno stream aperto che il
/// journal ha chiuso.
pub(crate) fn resync(
    ids: &mut Ids,
    reason: streaming::ResyncReason,
    request: Option<&MessageId>,
) -> Result<Message, WireError> {
    let correlation = match request {
        Some(request) => Some(correlation(request)?),
        None => None,
    };
    Ok(message(
        ids.next("resync")?,
        MessageType::ResyncRequired,
        correlation.as_ref(),
        ControllerMessage::ResyncRequired(ResyncRequired {
            reason: resync_reason(reason),
        }),
    ))
}

/// Il motivo di una ripresa rifiutata, come nome della superficie B.
pub(crate) fn resync_reason(reason: streaming::ResyncReason) -> ResyncReason {
    match reason {
        streaming::ResyncReason::RetentionExpired => ResyncReason::RetentionExpired,
        streaming::ResyncReason::EpochChanged => ResyncReason::EpochChanged,
        streaming::ResyncReason::GrantsChanged => ResyncReason::GrantsChanged,
        streaming::ResyncReason::InvalidCursor => ResyncReason::InvalidCursor,
    }
}

/// Motivo per cui uno stream aperto è stato chiuso dal journal o dai grant,
/// quando al client va chiesto uno snapshot nuovo; `None` per una chiusura
/// decisa da chi serve la connessione, che al client non dice nulla.
pub(crate) fn closed_reason(reason: CloseReason) -> Option<ResyncReason> {
    match reason {
        CloseReason::GrantsChanged => Some(ResyncReason::GrantsChanged),
        CloseReason::EpochChanged => Some(ResyncReason::EpochChanged),
        CloseReason::RetentionExpired => Some(ResyncReason::RetentionExpired),
        CloseReason::ClientDisconnected => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authz::{ProvenanceFault, SuspensionReason};
    use crate::streaming::{Destination, StreamEventId};
    use totum_contract::MAX_MESSAGE_BYTES;
    use totum_contract::envelope::Correlation;
    use totum_contract::ids::{
        CapabilityId, CorrelationId, ProductId, ProjectId, RequestId, SessionId,
    };
    use totum_contract::surface_b::{
        CommandLookupOutcome, ProjectList, ProjectView, RequestDescriptor, RequestKind,
        RequestState, RequestUpdate, RiskBasis, RiskClass, SessionUpdate, SessionView,
        StructuredAction,
    };
    use totum_contract::surface_c::{SessionMode, SessionState};

    fn session_update(session: &str, capabilities: usize) -> Message {
        Message {
            envelope: Envelope::new(
                ApiSurface::Controller,
                ADMIN_SURFACE_VERSION,
                MessageId::new(format!("evt.session.{session}")).expect("identificatore"),
                MessageType::SessionUpdate,
            ),
            body: Body::Controller(ControllerMessage::SessionUpdate(SessionUpdate {
                session: SessionView {
                    session_id: SessionId::new(session).expect("sessione"),
                    product_id: ProductId::new("reference").expect("prodotto"),
                    project_id: ProjectId::new("proj.one").expect("progetto"),
                    revision: 1,
                    mode: SessionMode::Observed,
                    state: SessionState::Working,
                    conversation: None,
                    execution: None,
                    capabilities: (0..capabilities)
                        .map(|index| {
                            CapabilityId::new(format!("capability.{index:03}.{}", "x".repeat(110)))
                                .expect("capability")
                        })
                        .collect(),
                    unavailable_capabilities: Vec::new(),
                    ended: None,
                },
            })),
        }
    }

    fn request_update(session: &str, request: &str) -> Message {
        Message {
            envelope: Envelope::new(
                ApiSurface::Controller,
                ADMIN_SURFACE_VERSION,
                MessageId::new(format!("evt.request.{request}")).expect("identificatore"),
                MessageType::RequestUpdate,
            ),
            body: Body::Controller(ControllerMessage::RequestUpdate(RequestUpdate {
                request: RequestDescriptor {
                    request_id: RequestId::new(request).expect("richiesta"),
                    session_id: SessionId::new(session).expect("sessione"),
                    session_revision: 1,
                    kind: RequestKind::Approval,
                    action: StructuredAction {
                        description: "Run the synthetic test command".to_owned(),
                        digest: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
                            .parse()
                            .expect("impronta"),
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

    const ADMIN_EVENT: &str = r#"{"schemaVersion":1,"kind":"controllerChanged","controller":"local-test","change":"enabled","grantRevision":1}"#;

    fn event(id: &str, document: Option<&Message>) -> StreamEvent {
        StreamEvent {
            event_id: StreamEventId::new(id).expect("identificatore"),
            destination: Destination::hub(),
            project: None,
            payload: match document {
                Some(document) => encode(document).expect("documento codificabile"),
                None => ADMIN_EVENT.to_owned(),
            },
        }
    }

    fn open_id() -> MessageId {
        MessageId::new("cli.open.1").expect("identificatore")
    }

    fn body(message: &Message) -> &ControllerMessage {
        let Body::Controller(body) = &message.body else {
            panic!("messaggio della superficie del controller: {message:?}")
        };
        body
    }

    fn correlation_of(message: &Message) -> Option<&str> {
        message
            .envelope
            .correlation_id
            .as_ref()
            .map(CorrelationId::as_str)
    }

    #[test]
    fn every_authorization_refusal_becomes_a_redacted_rejected_receipt() {
        let command: CommandId = "cmd.one".parse().expect("comando");
        for (error, code, retryable, detail) in [
            (
                AuthzError::ConfirmationRequired,
                ErrorCode::ConfirmationRequired,
                true,
                "confirmationRequired",
            ),
            (
                AuthzError::SessionNotGranted,
                ErrorCode::PermissionDenied,
                false,
                "sessionNotGranted",
            ),
            (
                AuthzError::ProjectNotGranted,
                ErrorCode::PermissionDenied,
                false,
                "projectNotGranted",
            ),
            (
                AuthzError::ActionNotGranted,
                ErrorCode::PermissionDenied,
                false,
                "actionNotGranted",
            ),
            (
                AuthzError::KindNotGranted(RequestKind::Input),
                ErrorCode::PermissionDenied,
                false,
                "kindNotGranted",
            ),
            (
                AuthzError::ClassAboveGrant {
                    risk: RiskClass::High,
                    granted: RiskClass::Low,
                },
                ErrorCode::PermissionDenied,
                false,
                "classAboveGrant",
            ),
            (
                AuthzError::Suspended {
                    reason: SuspensionReason::ClassDiscrepancies,
                },
                ErrorCode::PermissionDenied,
                false,
                "suspended",
            ),
            (
                AuthzError::UnverifiedProvenance(ProvenanceFault::UnknownSession),
                ErrorCode::PermissionDenied,
                false,
                "unverifiedProvenance",
            ),
        ] {
            let receipt = denial_receipt(&command, &error);
            assert_eq!(receipt.command_id, command);
            assert_eq!(receipt.state, CommandState::Rejected);
            assert!(receipt.outcome.is_none());
            let refusal = receipt.error.expect("errore del rifiuto");
            assert_eq!(refusal.code, code, "{error}");
            assert_eq!(refusal.retryable, retryable, "{error}");
            assert_eq!(refusal.detail.as_deref(), Some(detail), "{error}");
            // Il dettaglio è il solo nome della variante: non porta la classe,
            // il tipo né la sessione del rifiuto.
            assert!(!detail.contains("high") && !detail.contains("Input"));
        }

        let mut ids = Ids::new();
        let message = receipt(
            &mut ids,
            denial_receipt(&command, &AuthzError::ConfirmationRequired),
        )
        .expect("ricevuta sul filo");
        assert_eq!(message.message_type(), MessageType::CommandReceipt);
        assert_eq!(message.envelope.correlation_id, None);
        assert_eq!(message.envelope.message_id.as_str(), "totum.receipt.1");
        assert_eq!(
            message.envelope.message_type.correlation(),
            Correlation::Forbidden
        );
        encode(&message).expect("la ricevuta è codificabile");
    }

    #[test]
    fn a_project_list_answers_its_request_and_is_not_a_delivery() {
        let project = ProjectView {
            project_id: "prj.5e1d9c4b7a3028f6".parse().expect("progetto"),
            label: Some("totum-daemon".to_owned()),
            agents: vec!["gemini-cli".parse().expect("agente")],
        };
        for (list, expected) in [
            (
                ProjectList {
                    projects: vec![project.clone()],
                    truncated: false,
                },
                serde_json::json!({
                    "projects": [{
                        "projectId": "prj.5e1d9c4b7a3028f6",
                        "label": "totum-daemon",
                        "agents": ["gemini-cli"]
                    }],
                    "truncated": false
                }),
            ),
            (
                ProjectList {
                    projects: Vec::new(),
                    truncated: true,
                },
                serde_json::json!({ "projects": [], "truncated": true }),
            ),
        ] {
            let message = project_list(&mut Ids::new(), list, &open_id()).expect("elenco sul filo");
            assert_eq!(message.message_type(), MessageType::ProjectList);
            assert_eq!(correlation_of(&message), Some("cli.open.1"));
            assert_eq!(message.envelope.message_id.as_str(), "totum.list.1");
            let text = encode(&message).expect("l'elenco è codificabile");
            let document: serde_json::Value = serde_json::from_str(&text).expect("JSON");
            assert_eq!(document["projects"], expected["projects"], "{text}");
            assert_eq!(document["truncated"], expected["truncated"], "{text}");
            assert_eq!(document["type"], "projectList");
            assert_eq!(document["correlationId"], "cli.open.1");
        }
    }

    #[test]
    fn an_empty_snapshot_is_one_final_empty_part_with_the_cursor() {
        let outbound = snapshot(
            &mut Ids::new(),
            &[],
            &Cursor::from_token("c0000000000000001"),
            &open_id(),
        )
        .expect("parti");
        assert_eq!(
            outbound.deliveries, 0,
            "le parti di uno snapshot non sono consegne"
        );
        let parts = outbound.messages;
        assert_eq!(parts.len(), 1, "uno snapshot vuoto è una sola parte");
        assert_eq!(correlation_of(&parts[0]), Some("cli.open.1"));
        let ControllerMessage::StreamSnapshot(part) = body(&parts[0]) else {
            panic!("attesa una parte di snapshot: {:?}", parts[0]);
        };
        assert!(part.events.is_empty());
        assert!(part.is_final);
        assert_eq!(
            part.cursor.as_ref().map(StreamCursor::as_str),
            Some("c0000000000000001")
        );
        encode(&parts[0]).expect("la parte è codificabile");
    }

    #[test]
    fn a_snapshot_is_split_in_correlated_parts_and_only_the_last_is_final() {
        // Settanta eventi, uno dell'amministrazione ogni dieci: i documenti
        // della superficie B sono sessantatré.
        let events: Vec<StreamEvent> = (0..70)
            .map(|index| {
                if index % 10 == 3 {
                    event(&format!("admin.{index}"), None)
                } else {
                    event(
                        &format!("evt.{index}"),
                        Some(&request_update("sess.one", &format!("req.{index}"))),
                    )
                }
            })
            .collect();
        let visible: Vec<usize> = (0..70).filter(|index| index % 10 != 3).collect();
        let parts = snapshot(
            &mut Ids::new(),
            &events,
            &Cursor::from_token("c0042"),
            &open_id(),
        )
        .expect("parti")
        .messages;
        let documents: Vec<&Message> = parts
            .iter()
            .flat_map(|part| match body(part) {
                ControllerMessage::StreamSnapshot(part) => &part.events,
                other => panic!("attesa una parte di snapshot: {other:?}"),
            })
            .collect();
        assert_eq!(
            documents.len(),
            visible.len(),
            "i documenti sono tutti e soli quelli della superficie B"
        );
        for (document, index) in documents.iter().zip(&visible) {
            assert_eq!(
                document.envelope.message_id.as_str(),
                format!("evt.request.req.{index}"),
                "l'ordine del journal è conservato"
            );
        }
        assert_eq!(
            parts.len(),
            visible.len().div_ceil(MAX_SNAPSHOT_EVENTS),
            "al più {MAX_SNAPSHOT_EVENTS} documenti per parte"
        );
        for (position, part) in parts.iter().enumerate() {
            assert_eq!(part.message_type(), MessageType::StreamSnapshot);
            assert_eq!(
                correlation_of(part),
                Some("cli.open.1"),
                "ogni parte risponde allo streamOpen"
            );
            let ControllerMessage::StreamSnapshot(snapshot) = body(part) else {
                panic!("attesa una parte di snapshot");
            };
            assert!(snapshot.events.len() <= MAX_SNAPSHOT_EVENTS);
            let last = position + 1 == parts.len();
            assert_eq!(snapshot.is_final, last, "solo l'ultima parte è finale");
            assert_eq!(
                snapshot.cursor.is_some(),
                last,
                "il cursore è solo nell'ultima parte"
            );
            assert_eq!(
                snapshot.cursor.as_ref().map(StreamCursor::as_str),
                last.then_some("c0042")
            );
            let text = encode(part).expect("parte codificabile");
            assert!(text.len() <= MAX_MESSAGE_BYTES);
        }
        for part in &parts[..parts.len() - 1] {
            match body(part) {
                ControllerMessage::StreamSnapshot(snapshot) => {
                    assert_eq!(
                        snapshot.events.len(),
                        MAX_SNAPSHOT_EVENTS,
                        "le parti non finali sono piene"
                    );
                }
                other => panic!("attesa una parte di snapshot: {other:?}"),
            }
        }
        let ids: Vec<&str> = parts
            .iter()
            .map(|part| part.envelope.message_id.as_str())
            .collect();
        assert_eq!(
            ids,
            (1..=parts.len())
                .map(|index| format!("totum.snapshot.{index}"))
                .collect::<Vec<_>>(),
            "ogni parte ha un identificativo nuovo"
        );
    }

    #[test]
    fn a_part_never_exceeds_the_message_limit() {
        // Dieci viste con 64 capability da oltre cento caratteri: insieme
        // eccedono i 64 KiB, quindi la traduzione apre più parti.
        let events: Vec<StreamEvent> = (0..10)
            .map(|index| {
                event(
                    &format!("evt.{index}"),
                    Some(&session_update(&format!("s{index}"), 64)),
                )
            })
            .collect();
        let whole: usize = events.iter().map(|event| event.payload.len()).sum();
        assert!(
            whole > MAX_MESSAGE_BYTES,
            "le viste insieme eccedono il limite: {whole}"
        );
        let parts = snapshot(
            &mut Ids::new(),
            &events,
            &Cursor::from_token("c0042"),
            &open_id(),
        )
        .expect("parti")
        .messages;
        assert!(
            parts.len() >= 2,
            "le viste non stanno in una sola parte: {}",
            parts.len()
        );
        let mut documents = Vec::new();
        for part in &parts {
            let text = encode(part).expect("parte codificabile");
            assert!(text.len() <= MAX_MESSAGE_BYTES, "{} byte", text.len());
            if let ControllerMessage::StreamSnapshot(snapshot) = body(part) {
                documents.extend(
                    snapshot
                        .events
                        .iter()
                        .map(|document| document.envelope.message_id.as_str().to_owned()),
                );
            }
        }
        let expected: Vec<String> = (0..10)
            .map(|index| format!("evt.session.s{index}"))
            .collect();
        assert_eq!(documents, expected, "nessuna vista è perduta né riordinata");
    }

    /// Limite di prova al posto di `MAX_MESSAGE_BYTES`. Con i limiti di oggi un
    /// documento valido non raggiunge da solo i 64 KiB, quindi il salto si
    /// prova con lo stesso algoritmo e un limite più piccolo: una richiesta o
    /// una vista con poche capability ci stanno da sole in una parte, una
    /// vista con 64 capability no.
    const PROBE_LIMIT: usize = 6 * 1024;

    /// Una vista che, da sola, supera il limite di prova.
    fn oversized(session: &str) -> Message {
        session_update(session, 64)
    }

    /// Lo stesso algoritmo di [`snapshot`], con il limite di prova.
    fn split_at_probe_limit(events: &[StreamEvent]) -> Outbound {
        split(
            &mut Ids::new(),
            events,
            &Cursor::from_token("c0042"),
            &open_id(),
            PROBE_LIMIT,
        )
        .expect("parti")
    }

    /// Byte della parte non finale che conterrebbe i documenti indicati: la
    /// misura della traduzione.
    fn measured(events: &[&Message]) -> usize {
        part_bytes(
            &MessageId::new("totum.snapshot.1").expect("identificatore"),
            events.iter().copied(),
            &CorrelationId::new("cli.open.1").expect("correlazione"),
            false,
            None,
        )
        .expect("misura")
    }

    /// Identificativi dei documenti delle parti, nell'ordine in cui arrivano.
    fn document_ids(outbound: &Outbound) -> Vec<&str> {
        outbound
            .messages
            .iter()
            .flat_map(|part| match body(part) {
                ControllerMessage::StreamSnapshot(part) => part.events.as_slice(),
                other => panic!("attesa una parte di snapshot: {other:?}"),
            })
            .map(|document| document.envelope.message_id.as_str())
            .collect()
    }

    /// Ogni parte codifica entro il limite, risponde allo `streamOpen` ed è
    /// finale — con il cursore — soltanto l'ultima.
    fn assert_parts_within(outbound: &Outbound, limit: usize) {
        let parts = &outbound.messages;
        assert!(!parts.is_empty(), "uno snapshot ha sempre una parte finale");
        for (position, part) in parts.iter().enumerate() {
            assert_eq!(correlation_of(part), Some("cli.open.1"));
            let snapshot = match body(part) {
                ControllerMessage::StreamSnapshot(snapshot) => snapshot,
                other => panic!("attesa una parte di snapshot: {other:?}"),
            };
            let last = position + 1 == parts.len();
            assert_eq!(snapshot.is_final, last, "solo l'ultima parte è finale");
            assert_eq!(
                snapshot.cursor.as_ref().map(StreamCursor::as_str),
                last.then_some("c0042"),
                "il cursore è solo nell'ultima parte"
            );
            let bytes = encoded_len(part).expect("parte codificabile");
            assert!(bytes <= limit, "la parte {position} è di {bytes} byte");
        }
    }

    /// Il salto è segnalato con tipo, identificativo e dimensioni, e senza
    /// contenuto del documento.
    fn assert_skipped(outbound: &Outbound, kind: &'static str, event_id: &str, limit: usize) {
        assert_eq!(outbound.skipped.len(), 1, "{:?}", outbound.skipped);
        let skipped = &outbound.skipped[0];
        assert_eq!(skipped.kind, kind);
        assert_eq!(skipped.event_id, event_id);
        assert_eq!(skipped.limit, limit);
        assert!(
            skipped.bytes > limit,
            "il messaggio che lo conterrebbe supera il limite: {}",
            skipped.bytes
        );
        let line = skipped.to_string();
        assert!(
            line.contains(kind) && line.contains(event_id),
            "tipo e identificativo: {line}"
        );
        // Né la sessione del documento, né una capability, né il nome con cui
        // la prova distingue i documenti: la riga porta solo tipo,
        // identificativo dell'evento e dimensioni.
        for content in ["s.oversized", "s.before", "s.after", "sess.one", "xxxx"] {
            assert!(
                !line.contains(content),
                "la riga non porta contenuto del documento: {line}"
            );
        }
    }

    #[test]
    fn a_document_too_large_for_a_part_is_skipped_even_in_the_last_position() {
        let events = [
            event("evt.first", Some(&request_update("sess.one", "req.first"))),
            event(
                "evt.second",
                Some(&request_update("sess.one", "req.second")),
            ),
            event("evt.oversized", Some(&oversized("s.oversized"))),
        ];
        let outbound = split_at_probe_limit(&events);
        assert_parts_within(&outbound, PROBE_LIMIT);
        assert_eq!(
            document_ids(&outbound),
            ["evt.request.req.first", "evt.request.req.second"],
            "i documenti consegnabili arrivano tutti, nell'ordine"
        );
        assert_eq!(
            outbound.messages.len(),
            1,
            "le due richieste stanno nella parte finale"
        );
        assert_eq!(outbound.deliveries, 0, "le parti non sono consegne");
        assert_skipped(&outbound, "sessionUpdate", "evt.oversized", PROBE_LIMIT);

        // Se i documenti restanti riempiono una parte non finale fino al
        // limite, la parte finale — che porta anche il cursore — non li
        // tiene: escono in una parte non finale e la parte finale resta
        // vuota, con il cursore. Si codifica sempre.
        let big = session_update("s.big", 40);
        let limit = measured(&[&big]);
        let events = [
            event("evt.big", Some(&big)),
            event("evt.oversized", Some(&oversized("s.oversized"))),
        ];
        let outbound = split(
            &mut Ids::new(),
            &events,
            &Cursor::from_token("c0042"),
            &open_id(),
            limit,
        )
        .expect("parti");
        assert_parts_within(&outbound, limit);
        assert_eq!(document_ids(&outbound), ["evt.session.s.big"]);
        assert_eq!(outbound.messages.len(), 2);
        let ControllerMessage::StreamSnapshot(closing) = body(&outbound.messages[1]) else {
            panic!("attesa una parte di snapshot");
        };
        assert!(closing.events.is_empty(), "la parte finale resta vuota");
        assert_skipped(&outbound, "sessionUpdate", "evt.oversized", limit);
    }

    #[test]
    fn a_batch_that_fits_only_without_the_cursor_leaves_an_empty_final_part() {
        // La parte finale porta `final` e il cursore, che occupano più di una
        // parte non finale con gli stessi documenti: è misurata come le
        // altre e non chiude la connessione.
        let big = session_update("s.big", 40);
        let small = request_update("sess.one", "req.small");
        let limit = measured(&[&big, &small]);
        assert!(measured(&[&small]) < limit);
        let events = [
            event("evt.big", Some(&big)),
            event("evt.small", Some(&small)),
        ];
        let outbound = split(
            &mut Ids::new(),
            &events,
            &Cursor::from_token("c0042"),
            &open_id(),
            limit,
        )
        .expect("parti");
        assert_parts_within(&outbound, limit);
        assert!(outbound.skipped.is_empty(), "nessun documento è perduto");
        assert_eq!(
            document_ids(&outbound),
            ["evt.session.s.big", "evt.request.req.small"]
        );
        assert_eq!(
            outbound.messages.len(),
            2,
            "i documenti stanno in una parte non finale, la finale resta vuota"
        );
    }

    #[test]
    fn a_document_too_large_in_the_middle_is_skipped_and_the_others_keep_their_order() {
        let events = [
            event("evt.before", Some(&session_update("s.before", 32))),
            event("admin.1", None),
            event("evt.oversized", Some(&oversized("s.oversized"))),
            event("evt.after", Some(&session_update("s.after", 32))),
        ];
        let outbound = split_at_probe_limit(&events);
        assert_parts_within(&outbound, PROBE_LIMIT);
        assert_eq!(
            document_ids(&outbound),
            ["evt.session.s.before", "evt.session.s.after"],
            "l'ordine del journal è conservato attorno al documento saltato"
        );
        assert_eq!(
            outbound.messages.len(),
            2,
            "una parte per lato del documento saltato: insieme eccedono il limite"
        );
        assert_skipped(&outbound, "sessionUpdate", "evt.oversized", PROBE_LIMIT);
    }

    #[test]
    fn a_snapshot_of_only_oversized_documents_is_an_empty_final_part_with_the_cursor() {
        let events = [
            event("evt.oversized", Some(&oversized("s.oversized"))),
            event("admin.1", None),
            event("evt.oversized.again", Some(&oversized("s.again"))),
        ];
        let outbound = split_at_probe_limit(&events);
        assert_parts_within(&outbound, PROBE_LIMIT);
        assert_eq!(outbound.messages.len(), 1, "una sola parte, finale e vuota");
        assert!(document_ids(&outbound).is_empty());
        assert_eq!(outbound.deliveries, 0);
        let ids: Vec<&str> = outbound
            .skipped
            .iter()
            .map(|skipped| skipped.event_id.as_str())
            .collect();
        assert_eq!(ids, ["evt.oversized", "evt.oversized.again"]);
        for skipped in &outbound.skipped {
            assert_eq!(skipped.kind, "sessionUpdate");
            assert_eq!(skipped.limit, PROBE_LIMIT);
        }
    }

    #[test]
    fn an_oversized_delivery_is_skipped_and_the_next_one_keeps_its_seq() {
        let deliveries = [
            Delivery {
                stream_seq: 1,
                cursor: Cursor::from_token("c000000000000000a"),
                event: event("evt.oversized", Some(&oversized("s.oversized"))),
            },
            Delivery {
                stream_seq: 2,
                cursor: Cursor::from_token("c000000000000000b"),
                event: event("evt.next", Some(&request_update("sess.one", "req.next"))),
            },
        ];

        // Consegna dal vivo: il documento successivo prende il numero d'ordine
        // che gli spetta, come se quello saltato non fosse mai passato.
        let live = deliver(&mut Ids::new(), &deliveries, 7, PROBE_LIMIT).expect("consegne");
        assert_eq!(
            live.deliveries, 1,
            "il documento saltato non è una consegna"
        );
        assert_eq!(live.messages.len(), 1);
        let ControllerMessage::StreamDelivery(delivery) = body(&live.messages[0]) else {
            panic!("attesa una consegna");
        };
        assert_eq!(
            delivery.seq, 7,
            "la consegna dopo il salto ha il suo numero"
        );
        assert_eq!(delivery.cursor.as_str(), "c000000000000000b");
        assert_eq!(
            delivery.message.envelope.message_id.as_str(),
            "evt.request.req.next"
        );
        assert!(encoded_len(&live.messages[0]).expect("misura") <= PROBE_LIMIT);
        assert_skipped(&live, "sessionUpdate", "evt.oversized", PROBE_LIMIT);

        // La ripresa segue la stessa regola: `streamResumed`, poi la sola
        // consegna consegnabile, numerata da uno.
        let resumed = resume(
            &mut Ids::new(),
            &Cursor::from_token("c0000000000000009"),
            &deliveries,
            false,
            &open_id(),
            1,
            PROBE_LIMIT,
        )
        .expect("ripresa");
        assert_eq!(resumed.deliveries, 1);
        assert_eq!(
            resumed.messages.len(),
            2,
            "`streamResumed` e la sola consegna consegnabile"
        );
        assert_eq!(
            resumed.messages[0].message_type(),
            MessageType::StreamResumed
        );
        let ControllerMessage::StreamDelivery(delivery) = body(&resumed.messages[1]) else {
            panic!("attesa una consegna");
        };
        assert_eq!(delivery.seq, 1);
        assert_eq!(
            delivery.message.envelope.message_id.as_str(),
            "evt.request.req.next"
        );
        assert_skipped(&resumed, "sessionUpdate", "evt.oversized", PROBE_LIMIT);
    }

    #[test]
    fn a_skipped_document_is_measured_with_the_identifier_of_the_part_it_would_open() {
        // `totum.snapshot.10` è un byte più lungo di `totum.snapshot.9`: un
        // documento che sta esattamente nel limite con il primo non ci sta con
        // il secondo. La misura usa l'identificativo della parte che il
        // documento aprirebbe davvero, non quello della parte in corso.
        let first = request_update("sess.one", "req.first");
        let second = request_update("sess.one", "req.second");
        let correlation = CorrelationId::new("cli.open.1").expect("correlazione");
        let bytes_within = |part: &str| {
            part_bytes(
                &MessageId::new(part).expect("identificatore"),
                std::iter::once(&second),
                &correlation,
                false,
                None,
            )
            .expect("misura")
        };
        let limit = bytes_within("totum.snapshot.9");
        assert_eq!(bytes_within("totum.snapshot.10"), limit + 1);
        let events = [
            event("evt.first", Some(&first)),
            event("evt.second", Some(&second)),
        ];
        // La parte in corso è la numero 9; quella che il secondo documento
        // aprirebbe è la 10, dove non sta.
        let outbound = split(
            &mut Ids(8),
            &events,
            &Cursor::from_token("c0042"),
            &open_id(),
            limit,
        )
        .expect("parti");
        assert_parts_within(&outbound, limit);
        assert_eq!(document_ids(&outbound), ["evt.request.req.first"]);
        assert_skipped(&outbound, "requestUpdate", "evt.second", limit);
        assert_eq!(outbound.skipped[0].bytes, limit + 1);
    }

    #[test]
    fn a_part_is_measured_even_beyond_the_limit_of_the_contract() {
        let correlation = CorrelationId::new("cli.open.1").expect("correlazione");
        let id = MessageId::new("totum.snapshot.1").expect("identificatore");
        let beyond = snapshot_message(
            id.clone(),
            vec![oversized("s.oversized"); 10],
            &correlation,
            false,
            None,
        );
        let EncodeError::TooLarge { found, .. } =
            encode(&beyond).expect_err("oltre il limite del contratto")
        else {
            panic!("atteso il rifiuto di un messaggio troppo grande");
        };
        assert!(found > MAX_MESSAGE_BYTES);
        assert_eq!(encoded_len(&beyond).expect("misura"), found);

        let within = snapshot_message(
            id,
            vec![oversized("s.oversized")],
            &correlation,
            false,
            None,
        );
        assert_eq!(
            encoded_len(&within).expect("misura"),
            encode(&within).expect("codificabile").len()
        );
    }

    #[test]
    fn only_stream_documents_are_delivered() {
        let update = request_update("sess.one", "req.one");
        assert!(stream_document(&event("evt.one", Some(&update))).is_some());
        assert!(
            stream_document(&event("evt.two", None)).is_none(),
            "un evento dell'amministrazione non è un documento B"
        );

        // Un messaggio di stream incorporato in un evento non si consegna.
        let beat = heartbeat(&mut Ids::new(), None, true).expect("battito");
        assert!(stream_document(&event("evt.three", Some(&beat))).is_none());
        let mut ids = Ids::new();
        let outcome = lookup(
            &mut ids,
            CommandLookupResult {
                command_id: "cmd.one".parse().expect("comando"),
                result: CommandLookupOutcome::NotFound,
            },
        )
        .expect("esito");
        assert!(stream_document(&event("evt.four", Some(&outcome))).is_none());
    }

    #[test]
    fn a_resume_is_a_correlated_resumed_then_the_deliveries() {
        let deliveries = [
            Delivery {
                stream_seq: 1,
                cursor: Cursor::from_token("c000000000000000a"),
                event: event("evt.a", Some(&request_update("sess.one", "req.a"))),
            },
            Delivery {
                stream_seq: 2,
                cursor: Cursor::from_token("c000000000000000b"),
                event: event("admin.b", None),
            },
            Delivery {
                stream_seq: 3,
                cursor: Cursor::from_token("c000000000000000c"),
                event: event("evt.c", Some(&session_update("sess.two", 1))),
            },
        ];
        let outbound = resumed(
            &mut Ids::new(),
            &Cursor::from_token("c0000000000000009"),
            &deliveries,
            false,
            &open_id(),
            1,
        )
        .expect("ripresa");
        assert_eq!(
            outbound.deliveries, 2,
            "solo i documenti consegnati contano"
        );
        let messages = &outbound.messages;
        assert_eq!(
            messages.len(),
            3,
            "l'evento dell'amministrazione non si consegna"
        );
        assert_eq!(messages[0].message_type(), MessageType::StreamResumed);
        assert_eq!(correlation_of(&messages[0]), Some("cli.open.1"));
        match body(&messages[0]) {
            ControllerMessage::StreamResumed(resumed) => {
                assert_eq!(resumed.cursor.as_str(), "c0000000000000009");
                assert!(!resumed.up_to_date);
            }
            other => panic!("atteso streamResumed: {other:?}"),
        }
        let expected = ["c000000000000000a", "c000000000000000c"];
        for (index, (message, cursor)) in messages[1..].iter().zip(expected).enumerate() {
            assert_eq!(message.message_type(), MessageType::StreamDelivery);
            assert_eq!(message.envelope.correlation_id, None);
            match body(message) {
                ControllerMessage::StreamDelivery(delivery) => {
                    // Il `seq` conta le consegne fatte, non gli eventi saltati.
                    assert_eq!(delivery.seq, index as u64 + 1);
                    assert_eq!(delivery.cursor.as_str(), cursor);
                    assert!(delivery.message.message_type().is_stream_document());
                }
                other => panic!("attesa una consegna: {other:?}"),
            }
            encode(message).expect("consegna codificabile");
        }

        let live = super::deliveries(&mut Ids::new(), &deliveries, 4).expect("consegne");
        assert_eq!(live.deliveries, 2);
        let seqs: Vec<u64> = live
            .messages
            .iter()
            .map(|message| match body(message) {
                ControllerMessage::StreamDelivery(delivery) => delivery.seq,
                other => panic!("attesa una consegna: {other:?}"),
            })
            .collect();
        assert_eq!(
            seqs,
            vec![4, 5],
            "il numero riprende da quello dello stream"
        );
    }

    #[test]
    fn a_heartbeat_repeats_the_cursor_and_declares_the_silence() {
        let silent = heartbeat(
            &mut Ids::new(),
            Some(&Cursor::from_token("c0000000000000001")),
            true,
        )
        .expect("battito");
        assert_eq!(silent.message_type(), MessageType::Heartbeat);
        assert_eq!(silent.envelope.correlation_id, None);
        match body(&silent) {
            ControllerMessage::Heartbeat(beat) => {
                assert_eq!(
                    beat.cursor.as_ref().map(StreamCursor::as_str),
                    Some("c0000000000000001")
                );
                assert!(beat.up_to_date);
            }
            other => panic!("atteso un battito: {other:?}"),
        }
        encode(&silent).expect("battito codificabile");
        let fresh = heartbeat(&mut Ids::new(), None, false).expect("battito senza cursore");
        match body(&fresh) {
            ControllerMessage::Heartbeat(beat) => {
                assert!(beat.cursor.is_none());
                assert!(!beat.up_to_date);
            }
            other => panic!("atteso un battito: {other:?}"),
        }
        encode(&fresh).expect("battito codificabile");
    }

    #[test]
    fn a_resync_is_correlated_only_when_it_answers_a_stream_open() {
        for (reason, name) in [
            (streaming::ResyncReason::InvalidCursor, "invalidCursor"),
            (streaming::ResyncReason::GrantsChanged, "grantsChanged"),
            (streaming::ResyncReason::EpochChanged, "epochChanged"),
            (
                streaming::ResyncReason::RetentionExpired,
                "retentionExpired",
            ),
        ] {
            assert_eq!(resync_reason(reason).wire_name(), name);
            let answered = resync(&mut Ids::new(), reason, Some(&open_id())).expect("resync");
            assert_eq!(answered.message_type(), MessageType::ResyncRequired);
            assert_eq!(correlation_of(&answered), Some("cli.open.1"));
            match body(&answered) {
                ControllerMessage::ResyncRequired(resync) => {
                    assert_eq!(resync.reason.wire_name(), name);
                }
                other => panic!("atteso resyncRequired: {other:?}"),
            }
            encode(&answered).expect("resync codificabile");
        }
        let spontaneous = resync(
            &mut Ids::new(),
            streaming::ResyncReason::GrantsChanged,
            None,
        )
        .expect("resync senza richiesta");
        assert_eq!(spontaneous.envelope.correlation_id, None);
        encode(&spontaneous).expect("resync codificabile");

        assert_eq!(
            closed_reason(CloseReason::ClientDisconnected),
            None,
            "una chiusura decisa da chi serve la connessione non dice nulla al client"
        );
        assert_eq!(
            closed_reason(CloseReason::RetentionExpired),
            Some(ResyncReason::RetentionExpired)
        );
        assert_eq!(
            closed_reason(CloseReason::EpochChanged),
            Some(ResyncReason::EpochChanged)
        );
        assert_eq!(
            closed_reason(CloseReason::GrantsChanged),
            Some(ResyncReason::GrantsChanged)
        );
    }

    #[test]
    fn a_lookup_result_is_not_a_correlated_response() {
        let message = lookup(
            &mut Ids::new(),
            CommandLookupResult {
                command_id: "cmd.one".parse().expect("comando"),
                result: CommandLookupOutcome::NotFound,
            },
        )
        .expect("esito");
        assert_eq!(message.message_type(), MessageType::CommandLookupResult);
        assert_eq!(message.envelope.correlation_id, None);
        assert_eq!(message.envelope.message_id.as_str(), "totum.lookup.1");
        match body(&message) {
            ControllerMessage::CommandLookupResult(result) => {
                assert_eq!(result.command_id.as_str(), "cmd.one");
                assert!(matches!(result.result, CommandLookupOutcome::NotFound));
            }
            other => panic!("atteso commandLookupResult: {other:?}"),
        }
        encode(&message).expect("esito codificabile");
    }
}
