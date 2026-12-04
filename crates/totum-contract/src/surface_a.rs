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
