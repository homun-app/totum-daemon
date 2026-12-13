//! Superficie A: amministrazione locale.
//!
//! Solo richiesta e risposta di stato e identità dell'hub. L'identità è
//! presente oppure non ancora inizializzata: non esiste un valore finto di
//! impronta per la prima esecuzione.
//!
//! Dal M2.3 (AD-030) `statusReport` porta anche il riepilogo facoltativo
//! dell'hub residente: stato dell'hub, adapter configurati con la loro
//! supervisione e conteggio delle sessioni del catalogo. Sono numeri e nomi,
//! mai contenuto di sessioni o identificativi del runtime.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};

use crate::error::{DecodeError, ValidationError};
use crate::ids::InvalidValue;
use crate::limits;
use crate::surface_c::SessionState;
use crate::wire::PayloadReader;

/// Richiesta di stato. Non ha campi.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct GetStatus {}

impl GetStatus {
    pub(crate) fn from_payload(_reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {})
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Risposta di stato dell'hub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusReport {
    /// Versione del prodotto hub, distinta dalla versione della superficie.
    pub hub_version: String,
    /// Identità dell'hub: presente oppure non ancora inizializzata.
    pub identity: IdentityState,
    /// Riepilogo dell'hub residente (M2.3). Facoltativo: un rapporto senza il
    /// campo resta valido e non lo scrive; il daemon che ospita l'hub lo
    /// porta sempre.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub: Option<HubSummary>,
}

impl StatusReport {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            hub_version: reader.take("hubVersion")?,
            identity: reader.take("identity")?,
            hub: reader.take_optional("hub")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        limits::validate_version_label("hubVersion", &self.hub_version)?;
        if let Some(hub) = &self.hub {
            hub.validate()?;
        }
        Ok(())
    }
}

/// Riepilogo dell'hub residente in uno `statusReport` (M2.3, AD-030).
///
/// Descrive soltanto ciò che l'amministrazione locale può osservare senza
/// leggere il journal: lo stato dell'hub, un nome per adapter con stato di
/// supervisione, generazione e fallimenti consecutivi, e quanti elementi del
/// catalogo sono conclusi o in ciascuno stato. Non porta identificativi di
/// sessione, del runtime o del fornitore.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubSummary {
    /// `running` oppure `faulted`.
    pub state: HubSummaryState,
    /// Adapter configurati, in ordine di nome e con nomi distinti; al più
    /// [`limits::MAX_SUMMARY_ADAPTERS`] voci.
    pub adapters: Vec<AdapterSummary>,
    pub sessions: SessionCounts,
}

impl HubSummary {
    /// Vero quando l'hub si è bloccato su una scrittura fallita.
    pub fn is_faulted(&self) -> bool {
        self.state == HubSummaryState::Faulted
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        const FIELD: &str = "hub.adapters";
        limits::check_len(FIELD, self.adapters.len(), limits::MAX_SUMMARY_ADAPTERS)?;
        let mut previous: Option<&str> = None;
        for adapter in &self.adapters {
            limits::validate_identifier(FIELD, &adapter.name)?;
            if previous.is_some_and(|name| name >= adapter.name.as_str()) {
                return Err(ValidationError::invalid(
                    FIELD,
                    "must list distinct adapter names in ascending order",
                ));
            }
            previous = Some(adapter.name.as_str());
        }
        self.sessions.validate()
    }
}

/// Stato dell'hub residente.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HubSummaryState {
    /// Il ciclo di supervisione è in corso.
    Running,
    /// Una scrittura sul journal è fallita e l'hub si è fermato: il daemon
    /// resta in esecuzione e risponde, ma gli adapter non sono più supervisionati.
    Faulted,
}

/// Adapter configurato, come appare nella supervisione dell'hub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterSummary {
    /// Nome con cui l'hub indica l'adapter.
    pub name: String,
    pub state: AdapterSummaryState,
    /// Generazione dell'host: avanza a ogni avvio, zero prima del primo.
    pub generation: u64,
    /// Fallimenti consecutivi osservati dal supervisore.
    pub consecutive_failures: u64,
}

/// Stato di un adapter nella supervisione.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AdapterSummaryState {
    /// Nessun tentativo ancora concluso.
    Starting,
    /// L'host dell'adapter è pronto.
    Ready,
    /// In attesa del prossimo tentativo, dopo un fallimento o una perdita.
    Backoff,
}

/// Sessioni del catalogo, divise fra concluse e in corso per stato.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionCounts {
    /// Sessioni nel catalogo.
    pub total: u64,
    /// Sessioni concluse.
    pub ended: u64,
    /// Sessioni non concluse per stato: voci in ordine di nome dello stato
    /// ([`SessionState::wire_name`]), stati distinti e `count` maggiore di
    /// zero. La somma dei `count` più `ended` è `total`.
    pub by_state: Vec<SessionStateCount>,
}

impl SessionCounts {
    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        const FIELD: &str = "hub.sessions";
        const BY_STATE: &str = "hub.sessions.byState";
        let mut accounted = self.ended;
        let mut previous: Option<&'static str> = None;
        for entry in &self.by_state {
            if entry.count == 0 {
                return Err(ValidationError::invalid(
                    BY_STATE,
                    "must count at least one session",
                ));
            }
            let name = entry.state.wire_name();
            if previous.is_some_and(|previous| previous >= name) {
                return Err(ValidationError::invalid(
                    BY_STATE,
                    "must list distinct session states in ascending name order",
                ));
            }
            previous = Some(name);
            accounted = accounted.checked_add(entry.count).ok_or_else(|| {
                ValidationError::invalid(FIELD, "the counts exceed the representable range")
            })?;
        }
        if accounted != self.total {
            return Err(ValidationError::invalid(
                FIELD,
                "the state counts plus the ended sessions must equal the total",
            ));
        }
        Ok(())
    }
}

/// Sessioni non concluse in uno stato.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStateCount {
    pub state: SessionState,
    pub count: u64,
}

/// Richiesta dell'impronta dell'hub. Non ha campi.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct GetHubIdentity {}

impl GetHubIdentity {
    pub(crate) fn from_payload(_reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {})
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Risposta con l'identità dell'hub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HubIdentityReport {
    pub identity: IdentityState,
}

impl HubIdentityReport {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            identity: reader.take("identity")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Richiesta di apertura della finestra di pairing nel daemon residente
/// (D12 P6). Non ha campi.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct OpenPairing {}

impl OpenPairing {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        reader.ensure_empty()?;
        Ok(Self {})
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Finestra di pairing aperta: il QR e il percorso manuale da mostrare.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingOpened {
    /// Identificativo della cerimonia, 32 esadecimali minuscoli.
    pub pairing_id: String,
    /// URI `totum://pair/1?...` del QR: il solo canale che porta il codice
    /// lungo. Non attraversa mai la rete.
    pub qr: String,
    /// Indirizzi `host:porta` della porta manuale, uno per famiglia.
    pub manual: Vec<String>,
    /// Codice breve di sei cifre.
    pub short_code: String,
    /// Scadenza della finestra in millisecondi dall'epoca Unix.
    pub expires_at_ms: u64,
}

impl PairingOpened {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let opened = Self {
            pairing_id: reader.take("pairingId")?,
            qr: reader.take("qr")?,
            manual: reader.take("manual")?,
            short_code: reader.take("shortCode")?,
            expires_at_ms: reader.take("expiresAtMs")?,
        };
        reader.ensure_empty()?;
        Ok(opened)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        if !is_lower_hex(&self.pairing_id, 32) {
            return Err(ValidationError::invalid(
                "pairingId",
                "must contain 32 lowercase hexadecimal characters",
            ));
        }
        if self.qr.len() > 2048 || !self.qr.starts_with("totum://pair/1?") {
            return Err(ValidationError::invalid(
                "qr",
                "must be a totum://pair/1 URI within the working limit",
            ));
        }
        if self.qr.chars().any(char::is_control) {
            return Err(ValidationError::invalid(
                "qr",
                "contains a control character",
            ));
        }
        validate_addresses("manual", &self.manual)?;
        if !is_digits(&self.short_code, 6) {
            return Err(ValidationError::invalid(
                "shortCode",
                "must contain six decimal digits",
            ));
        }
        if self.expires_at_ms == 0 {
            return Err(ValidationError::invalid(
                "expiresAtMs",
                "must be later than the epoch",
            ));
        }
        Ok(())
    }
}

/// Richiesta dello stato della finestra di pairing. Non ha campi.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PairingStatus {}

impl PairingStatus {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        reader.ensure_empty()?;
        Ok(Self {})
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Stato osservabile della finestra di pairing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingStatusReport {
    pub phase: PairingPhase,
    /// Identificativo della finestra corrente, assente quando `inactive`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing_id: Option<String>,
    /// Scadenza della finestra, assente quando `inactive`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
    /// Controller in attesa della conferma locale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<PairingPending>,
    /// Motivo dell'ultima conclusione o di un rifiuto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<PairingReason>,
}

impl PairingStatusReport {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let report = Self {
            phase: reader.take("phase")?,
            pairing_id: reader.take_optional("pairingId")?,
            expires_at_ms: reader.take_optional("expiresAtMs")?,
            pending: reader.take_optional("pending")?,
            reason: reader.take_optional("reason")?,
        };
        reader.ensure_empty()?;
        Ok(report)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        match self.phase {
            PairingPhase::Inactive => {
                if self.pairing_id.is_some()
                    || self.expires_at_ms.is_some()
                    || self.pending.is_some()
                {
                    return Err(ValidationError::invalid(
                        "phase",
                        "inactive does not carry a window",
                    ));
                }
            }
            _ => {
                let Some(pairing_id) = &self.pairing_id else {
                    return Err(ValidationError::invalid(
                        "pairingId",
                        "is required while a window exists",
                    ));
                };
                if !is_lower_hex(pairing_id, 32) {
                    return Err(ValidationError::invalid(
                        "pairingId",
                        "must contain 32 lowercase hexadecimal characters",
                    ));
                }
                if self.expires_at_ms.is_none_or(|value| value == 0) {
                    return Err(ValidationError::invalid(
                        "expiresAtMs",
                        "is required while a window exists",
                    ));
                }
            }
        }
        if self.phase == PairingPhase::AwaitingConfirmation && self.pending.is_none() {
            return Err(ValidationError::invalid(
                "pending",
                "is required while the local confirmation is due",
            ));
        }
        if self.pending.is_some() && self.phase != PairingPhase::AwaitingConfirmation {
            return Err(ValidationError::invalid(
                "pending",
                "is only used while the local confirmation is due",
            ));
        }
        if let Some(pending) = &self.pending {
            pending.validate()?;
        }
        Ok(())
    }
}

/// Controller in attesa della conferma locale.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairingPending {
    /// Codice di verifica di otto cifre mostrato sui due schermi.
    pub code: String,
    /// Nome dichiarato dal controller.
    pub name: String,
    /// Impronta della chiave pubblica del controller, 16 esadecimali.
    pub fingerprint: String,
    /// Identificativo scelto dall'hub, 32 esadecimali.
    pub controller_id: String,
}

impl PairingPending {
    fn validate(&self) -> Result<(), ValidationError> {
        if !is_digits(&self.code, 8) {
            return Err(ValidationError::invalid(
                "pending.code",
                "must contain eight decimal digits",
            ));
        }
        if self.name.is_empty() || self.name.chars().count() > 64 {
            return Err(ValidationError::invalid(
                "pending.name",
                "must contain between 1 and 64 characters",
            ));
        }
        if self.name.chars().any(char::is_control) {
            return Err(ValidationError::invalid(
                "pending.name",
                "contains a control character",
            ));
        }
        if !is_lower_hex(&self.fingerprint, 16) {
            return Err(ValidationError::invalid(
                "pending.fingerprint",
                "must contain 16 lowercase hexadecimal characters",
            ));
        }
        if !is_lower_hex(&self.controller_id, 32) {
            return Err(ValidationError::invalid(
                "pending.controllerId",
                "must contain 32 lowercase hexadecimal characters",
            ));
        }
        Ok(())
    }
}

/// Conferma o rifiuto locale dell'associazione proposta.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingConfirm {
    /// Identificativo della finestra a cui la decisione si riferisce.
    pub pairing_id: String,
    pub accepted: bool,
}

impl PairingConfirm {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let confirm = Self {
            pairing_id: reader.take("pairingId")?,
            accepted: reader.take("accepted")?,
        };
        reader.ensure_empty()?;
        Ok(confirm)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        if !is_lower_hex(&self.pairing_id, 32) {
            return Err(ValidationError::invalid(
                "pairingId",
                "must contain 32 lowercase hexadecimal characters",
            ));
        }
        Ok(())
    }
}

/// Esito della conferma locale.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingDecision {
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<PairingReason>,
}

impl PairingDecision {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let decision = Self {
            accepted: reader.take("accepted")?,
            reason: reader.take_optional("reason")?,
        };
        reader.ensure_empty()?;
        Ok(decision)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        if self.accepted && self.reason.is_some() {
            return Err(ValidationError::invalid(
                "reason",
                "is only used by a refusal",
            ));
        }
        Ok(())
    }
}

/// Rifiuto di una richiesta della finestra di pairing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingError {
    pub code: PairingReason,
    pub detail: String,
}

impl PairingError {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let error = Self {
            code: reader.take("code")?,
            detail: reader.take("detail")?,
        };
        reader.ensure_empty()?;
        Ok(error)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        limits::validate_detail("detail", &self.detail)
    }
}

/// Fase osservabile della finestra di pairing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PairingPhase {
    /// Nessuna finestra: nessuna porta è in ascolto.
    Inactive,
    /// Finestra aperta, porte in ascolto, nessun controller collegato.
    Listening,
    /// Controller proposto, in attesa della conferma locale.
    AwaitingConfirmation,
    /// Conferma acquisita, associazione in scrittura.
    Committing,
    /// Associazione scritta: l'esito resta osservabile.
    Confirmed,
    /// Finestra annullata.
    Cancelled,
    /// Commit fallito.
    Failed,
    /// Finestra scaduta.
    Expired,
}

/// Motivo di un rifiuto o di una conclusione della finestra.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PairingReason {
    /// Una finestra è già viva.
    AlreadyOpen,
    /// Il servizio non è disponibile in questo processo.
    Unavailable,
    /// Nessuna finestra esiste.
    NoWindow,
    /// La richiesta non è ammessa nella fase corrente.
    WrongPhase,
    /// L'identificativo non coincide con la finestra corrente.
    PairingMismatch,
    /// La finestra è scaduta.
    Expired,
    /// La conferma locale ha rifiutato l'associazione.
    LocalConfirmation,
    /// Il controller ha annullato.
    Controller,
    /// I tentativi della finestra sono esauriti.
    Attempts,
    /// La connessione è caduta prima del commit.
    LinkLost,
    /// Guasto interno del servizio o del commit.
    Internal,
}

/// Vero se `value` è esadecimale minuscolo della lunghezza in caratteri data.
fn is_lower_hex(value: &str, chars: usize) -> bool {
    value.len() == chars
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Vero se `value` è fatto di sole cifre decimali nella quantità data.
fn is_digits(value: &str, digits: usize) -> bool {
    value.len() == digits && value.bytes().all(|byte| byte.is_ascii_digit())
}

/// Regola degli indirizzi `host:porta` mostrati dalla console.
fn validate_addresses(field: &str, addresses: &[String]) -> Result<(), ValidationError> {
    if addresses.is_empty() || addresses.len() > 4 {
        return Err(ValidationError::invalid(
            field,
            "must contain between 1 and 4 addresses",
        ));
    }
    for address in addresses {
        if address.is_empty() || address.len() > 255 {
            return Err(ValidationError::invalid(
                field,
                "must contain addresses within the working limit",
            ));
        }
        if address
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
        {
            return Err(ValidationError::invalid(
                field,
                "contains spaces or control characters",
            ));
        }
    }
    Ok(())
}

/// Stato dell'identità dell'hub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum IdentityState {
    /// Prima esecuzione: nessuna identità è stata ancora creata.
    NotInitialized,
    /// Identità presente, con la sua impronta.
    Present { fingerprint: Fingerprint },
}

/// Impronta dell'identità dell'hub: stringa esadecimale di lunghezza pari.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Fingerprint(String);

impl Fingerprint {
    /// Crea un'impronta se rispetta il formato di lavoro.
    pub fn new(value: impl Into<String>) -> Result<Self, InvalidValue> {
        let value = value.into();
        if value.len() < 16 {
            return Err(InvalidValue {
                field: "Fingerprint",
                reason: "must contain at least 16 hexadecimal characters",
            });
        }
        if value.len() > limits::MAX_FINGERPRINT_BYTES {
            return Err(InvalidValue {
                field: "Fingerprint",
                reason: "is longer than the working limit",
            });
        }
        if value.len() % 2 != 0 {
            return Err(InvalidValue {
                field: "Fingerprint",
                reason: "must contain an even number of hexadecimal characters",
            });
        }
        if !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(InvalidValue {
                field: "Fingerprint",
                reason: "contains characters outside [0-9a-fA-F]",
            });
        }
        Ok(Self(value))
    }

    /// Restituisce l'impronta come stringa.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Fingerprint {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}
