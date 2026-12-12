//! Codifica e decodifica dei messaggi: JSON UTF-8, un documento per messaggio.
//!
//! La decodifica è difensiva: la lunghezza è limitata, il parsing avviene in
//! `catch_unwind`, i campi mancanti o malformati producono
//! [`DecodeError`] e nessun panico deve sfuggire. I campi non consumati dal
//! payload sono ignorati, così un'aggiunta minore non interrompe un lettore
//! precedente. Un tipo di messaggio sconosciuto, invece, è rifiutato.
//!
//! I documenti che un messaggio di stream incorpora (M3.1) sono messaggi
//! completi, decodificati con le stesse regole di uno di primo livello. Sono
//! ammessi soltanto `sessionUpdate` e `requestUpdate`, che non incorporano
//! nulla: l'annidamento non va oltre un livello e non esiste ricorsione da
//! seguire.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::envelope::{ApiSurface, Correlation, Envelope, MessageType};
use crate::error::{DecodeError, EncodeError};
use crate::ids::{CorrelationId, MessageId};
use crate::limits::MAX_MESSAGE_BYTES;
use crate::message::{AdapterMessage, AdminMessage, Body, ControllerMessage, Message};
use crate::version::Version;

/// Legge i campi del payload consumandoli. I campi non consumati sono ignorati.
pub struct PayloadReader {
    fields: Map<String, Value>,
}

impl PayloadReader {
    pub(crate) fn new(fields: Map<String, Value>) -> Self {
        Self { fields }
    }

    pub(crate) fn take<T: DeserializeOwned>(
        &mut self,
        field: &'static str,
    ) -> Result<T, DecodeError> {
        let value = self
            .fields
            .remove(field)
            .ok_or(DecodeError::MissingField { field })?;
        convert_field(field, value)
    }

    pub(crate) fn take_optional<T: DeserializeOwned>(
        &mut self,
        field: &'static str,
    ) -> Result<Option<T>, DecodeError> {
        match self.fields.remove(field) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => convert_field(field, value).map(Some),
        }
    }

    /// Come [`Self::take_optional`], ma il valore lo interpreta la funzione
    /// data, che ne restituisce il motivo del rifiuto. Serve a un campo la cui
    /// regola non coincide con il formato del suo tipo, per esempio una
    /// classe di rischio sconosciuta che si decodifica come assente anziché
    /// come errore. Il campo del rifiuto è sempre quello letto e anche un
    /// panico dell'interprete diventa un errore sul campo.
    pub(crate) fn take_optional_with<T>(
        &mut self,
        field: &'static str,
        interpret: impl FnOnce(Value) -> Result<T, String>,
    ) -> Result<Option<T>, DecodeError> {
        match self.fields.remove(field) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => catch(|| interpret(value))
                .unwrap_or_else(|panic| Err(panic))
                .map(Some)
                .map_err(|reason| DecodeError::InvalidField {
                    field: field.to_string(),
                    reason,
                }),
        }
    }

    /// Rifiuta i campi che il corpo non ha consumato. Serve ai messaggi che
    /// non ammettono aggiunte: un campo sconosciuto è un errore, non
    /// un'estensione ignorata.
    pub(crate) fn ensure_empty(&self) -> Result<(), DecodeError> {
        match self.fields.keys().next() {
            Some(field) => Err(DecodeError::InvalidField {
                field: field.clone(),
                reason: "is not part of this message type".to_owned(),
            }),
            None => Ok(()),
        }
    }

    /// Preleva un documento incorporato in un messaggio di stream: un
    /// messaggio completo della superficie `controller`, di un tipo che lo
    /// stream ammette. Ogni rifiuto è riportato sul campo che lo contiene.
    pub(crate) fn take_stream_document(
        &mut self,
        field: &'static str,
    ) -> Result<Message, DecodeError> {
        let value = self
            .fields
            .remove(field)
            .ok_or(DecodeError::MissingField { field })?;
        decode_stream_document(value, field)
    }

    /// Come [`Self::take_stream_document`], per un elenco di documenti: al
    /// più `limit`, e anche il limite superato è riportato sul campo.
    pub(crate) fn take_stream_documents(
        &mut self,
        field: &'static str,
        limit: usize,
    ) -> Result<Vec<Message>, DecodeError> {
        let value = self
            .fields
            .remove(field)
            .ok_or(DecodeError::MissingField { field })?;
        let Value::Array(items) = value else {
            return Err(DecodeError::InvalidField {
                field: field.to_string(),
                reason: "must be an array of stream documents".to_owned(),
            });
        };
        crate::limits::check_len(field, items.len(), limit)?;
        items
            .into_iter()
            .map(|item| decode_stream_document(item, field))
            .collect()
    }
}

/// Decodifica un messaggio completo delle superfici A, B e C.
pub fn decode(input: &[u8]) -> Result<Message, DecodeError> {
    if input.len() > MAX_MESSAGE_BYTES {
        return Err(DecodeError::TooLarge {
            limit: MAX_MESSAGE_BYTES,
        });
    }
    let parsed = catch(|| serde_json::from_slice::<Value>(input))
        .map_err(|reason| DecodeError::InvalidJson { reason })?;
    let value = parsed.map_err(|error| DecodeError::InvalidJson {
        reason: error.to_string(),
    })?;
    decode_value(value)
}

/// Decodifica un messaggio già letto come documento JSON. È lo stesso
/// percorso di [`decode`] per un messaggio di primo livello e per un documento
/// incorporato in un messaggio di stream.
fn decode_value(value: Value) -> Result<Message, DecodeError> {
    let Value::Object(mut fields) = value else {
        return Err(DecodeError::NotAnObject);
    };
    let envelope = read_envelope(&mut fields)?;
    let mut reader = PayloadReader::new(fields);
    let body = match envelope.surface {
        ApiSurface::Admin => Body::Admin(AdminMessage::decode_payload(
            envelope.message_type,
            &mut reader,
        )?),
        ApiSurface::Controller => Body::Controller(ControllerMessage::decode_payload(
            envelope.message_type,
            &mut reader,
        )?),
        ApiSurface::Adapter => Body::Adapter(AdapterMessage::decode_payload(
            envelope.message_type,
            &mut reader,
        )?),
    };
    let message = Message { envelope, body };
    message.validate()?;
    Ok(message)
}

/// Decodifica un documento incorporato in un messaggio di stream. Ogni
/// errore è riportato sul campo che lo contiene.
///
/// Prima di decodificare, il tipo dichiarato deve essere quello di un
/// documento dello stream: un messaggio di stream annidato in un altro è
/// rifiutato qui, senza essere letto a sua volta, così la profondità di
/// decodifica non segue l'annidamento dell'input.
fn decode_stream_document(value: Value, field: &'static str) -> Result<Message, DecodeError> {
    let refused = |reason: &str| DecodeError::InvalidField {
        field: field.to_string(),
        reason: reason.to_owned(),
    };
    if !value.is_object() {
        return Err(refused("must be a complete message, with its envelope"));
    }
    let declared = value
        .get("type")
        .and_then(Value::as_str)
        .and_then(|name| MessageType::parse(ApiSurface::Controller, name));
    if !declared.is_some_and(MessageType::is_stream_document) {
        return Err(refused(
            "must embed a sessionUpdate or a requestUpdate of the controller surface",
        ));
    }
    let message = decode_value(value).map_err(|error| match error {
        DecodeError::LimitExceeded { limit, found, .. } => DecodeError::LimitExceeded {
            field: field.to_string(),
            limit,
            found,
        },
        other => DecodeError::InvalidField {
            field: field.to_string(),
            reason: other.to_string(),
        },
    })?;
    if !message.message_type().is_stream_document() {
        return Err(refused(
            "must embed a sessionUpdate or a requestUpdate of the controller surface",
        ));
    }
    Ok(message)
}

/// Codifica un messaggio completo delle superfici A, B e C.
pub fn encode(message: &Message) -> Result<String, EncodeError> {
    message.validate().map_err(EncodeError::InvalidMessage)?;

    let value = message.to_object()?;
    let text = catch(|| serde_json::to_string(&value))
        .map_err(|reason| EncodeError::Serialization { reason })?
        .map_err(|error| EncodeError::Serialization {
            reason: error.to_string(),
        })?;
    if text.len() > MAX_MESSAGE_BYTES {
        return Err(EncodeError::TooLarge {
            limit: MAX_MESSAGE_BYTES,
            found: text.len(),
        });
    }
    Ok(text)
}

fn read_envelope(fields: &mut Map<String, Value>) -> Result<Envelope, DecodeError> {
    let surface_value: String = take_field(fields, "surface")?;
    let surface = ApiSurface::parse(&surface_value).ok_or(DecodeError::UnknownSurface {
        value: surface_value,
    })?;
    let version: Version = take_field(fields, "version")?;
    let message_id: MessageId = take_field(fields, "id")?;
    let type_value: String = take_field(fields, "type")?;
    let message_type =
        MessageType::parse(surface, &type_value).ok_or(DecodeError::UnknownMessageType {
            surface,
            message_type: type_value,
        })?;
    let correlation_id: Option<CorrelationId> = take_optional_field(fields, "correlationId")?;

    match (message_type.correlation(), &correlation_id) {
        (Correlation::Required, None) => {
            return Err(DecodeError::MissingField {
                field: "correlationId",
            });
        }
        (Correlation::Forbidden, Some(_)) => {
            return Err(DecodeError::InvalidField {
                field: "correlationId".to_string(),
                reason: "is only used by responses".to_string(),
            });
        }
        _ => {}
    }

    let envelope = Envelope {
        surface,
        version,
        message_id,
        message_type,
        correlation_id,
    };
    envelope.check_supported()?;
    Ok(envelope)
}

fn take_field<T: DeserializeOwned>(
    fields: &mut Map<String, Value>,
    field: &'static str,
) -> Result<T, DecodeError> {
    let value = fields
        .remove(field)
        .ok_or(DecodeError::MissingField { field })?;
    convert_field(field, value)
}

fn take_optional_field<T: DeserializeOwned>(
    fields: &mut Map<String, Value>,
    field: &'static str,
) -> Result<Option<T>, DecodeError> {
    match fields.remove(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => convert_field(field, value).map(Some),
    }
}

fn convert_field<T: DeserializeOwned>(field: &'static str, value: Value) -> Result<T, DecodeError> {
    let decoded = catch(|| serde_json::from_value::<T>(value)).map_err(|reason| {
        DecodeError::InvalidField {
            field: field.to_string(),
            reason,
        }
    })?;
    decoded.map_err(|error| DecodeError::InvalidField {
        field: field.to_string(),
        reason: error.to_string(),
    })
}

fn catch<T>(operation: impl FnOnce() -> T) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(operation)).map_err(|panic| panic_message(&panic))
}

fn panic_message(panic: &(dyn Any + Send)) -> String {
    if let Some(message) = panic.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = panic.downcast_ref::<String>() {
        message.clone()
    } else {
        "panic while decoding".to_string()
    }
}
