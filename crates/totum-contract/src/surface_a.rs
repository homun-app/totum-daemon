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
//!
//! Dal D15 (AD-051) la superficie chiede anche l'arresto ordinato del daemon
//! con `shutdown`/`shutdownAccepted`, due messaggi senza campi.
//!
//! Dal D16 (AD-058) la superficie legge il log del daemon residente con
//! `readLog`/`logRecords`, rifiuta con `logError` quando il log non è
//! disponibile e lo `statusReport` porta lo stato del log (`log`).
//!
//! Dal N2 (AD-059) ogni voce di `controllerList` porta le azioni concesse del
//! controller (`actions`), soltanto quando non sono vuote.
//!
//! Dal N7 (AD-059) la superficie governa con il daemon acceso l'elenco locale
//! dei progetti consentiti: `listLocalProjects`/`localProjectList` — che, a
//! differenza del `projectList` del controller, porta i percorsi —,
//! `addProject`/`projectAdded`, `removeProject`/`projectRemoved` e il rifiuto
//! `projectError`.
//!
//! Dal 22 dicembre 2026 (AD-070, AD-071) lo `statusReport` porta
//! l'identificativo di build del daemon (`buildId`), una voce dell'elenco può
//! essere `pending` — associata, in attesa del primo contatto del telefono —,
//! `pairingConfirm` porta i grant con cui l'associazione nasce, `cancelPairing`
//! annulla la finestra corrente, e `setControllerGrants` e `renameController`
//! cambiano i permessi e il nome di un telefono con il daemon acceso.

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
    /// Stato del canale TLS del controller nel daemon residente (D14).
    /// Facoltativo come `hub`: un rapporto senza il campo resta valido.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<ChannelSummary>,
    /// Stato del log del daemon residente (D16). Facoltativo come `hub`: un
    /// rapporto senza il campo resta valido.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<LogSummary>,
    /// Identificativo di build del daemon (AD-072): l'impronta SHA-256 del suo
    /// eseguibile, 64 esadecimali minuscoli. Facoltativo come `hub`: un
    /// rapporto senza il campo resta valido.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_id: Option<String>,
}

impl StatusReport {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            hub_version: reader.take("hubVersion")?,
            identity: reader.take("identity")?,
            hub: reader.take_optional("hub")?,
            channel: reader.take_optional("channel")?,
            log: reader.take_optional("log")?,
            build_id: reader.take_optional("buildId")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        limits::validate_version_label("hubVersion", &self.hub_version)?;
        if let Some(hub) = &self.hub {
            hub.validate()?;
        }
        if let Some(channel) = &self.channel {
            channel.validate()?;
        }
        if let Some(build_id) = &self.build_id
            && !is_lower_hex(build_id, 64)
        {
            return Err(ValidationError::invalid(
                "buildId",
                "must contain 64 lowercase hexadecimal characters",
            ));
        }
        Ok(())
    }
}

/// Stato del canale TLS del controller (D14): spento, oppure in ascolto sulla
/// porta effettiva aperta all'avvio. Non dice nulla delle connessioni.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ChannelSummary {
    /// `channel.json` assente o spento: nessuna porta di rete è aperta.
    Off,
    /// Listener TLS in ascolto sulla porta indicata.
    Listening { port: u16 },
}

impl ChannelSummary {
    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        match self {
            Self::Off => Ok(()),
            Self::Listening { port } if *port >= 1024 => Ok(()),
            Self::Listening { .. } => Err(ValidationError::invalid(
                "channel.port",
                "must be between 1024 and 65535",
            )),
        }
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
    /// Il telefono già attivo con la stessa chiave (AD-070): soltanto con
    /// `reason: "alreadyPaired"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<PairingConflict>,
}

impl PairingStatusReport {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let report = Self {
            phase: reader.take("phase")?,
            pairing_id: reader.take_optional("pairingId")?,
            expires_at_ms: reader.take_optional("expiresAtMs")?,
            pending: reader.take_optional("pending")?,
            reason: reader.take_optional("reason")?,
            conflict: reader.take_optional("conflict")?,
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
        if self.conflict.is_some() && self.reason != Some(PairingReason::AlreadyPaired) {
            return Err(ValidationError::invalid(
                "conflict",
                "is only used when the reason is alreadyPaired",
            ));
        }
        if let Some(conflict) = &self.conflict {
            conflict.validate()?;
        }
        Ok(())
    }
}

/// Il telefono già attivo che porta la stessa chiave di quello che si sta
/// associando (AD-070): la finestra è finita senza associazione e il foglio
/// offre di revocarlo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairingConflict {
    /// Identificativo della voce attiva nel registro.
    pub controller_id: String,
    /// Nome della voce attiva.
    pub name: String,
}

impl PairingConflict {
    fn validate(&self) -> Result<(), ValidationError> {
        limits::validate_identifier("conflict.controllerId", &self.controller_id)?;
        validate_display_name("conflict.name", &self.name)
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

/// Insieme dei grant di un controller come viaggia sull'amministrazione locale
/// (AD-071): con quali nasce l'associazione (`pairingConfirm`) e con quali
/// viene riscritta (`setControllerGrants`). È l'intero insieme — classe
/// massima, destinazioni, tipi di richiesta e azioni — nella stessa forma
/// dell'elenco dei controller; un campo sconosciuto è rifiutato.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GrantSet {
    /// Classe massima che il telefono può decidere.
    pub max_class: crate::surface_b::RiskClass,
    /// Destinazioni visibili (`hub`, `project:<id>`, `session:<id>`),
    /// distinte: l'insieme vuoto non dà visibilità su nulla.
    pub destinations: Vec<String>,
    /// Tipi di richiesta ammessi, distinti.
    pub kinds: Vec<crate::surface_b::RequestKind>,
    /// Azioni concesse, distinte.
    pub actions: Vec<crate::surface_b::ControllerAction>,
}

impl GrantSet {
    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        for destination in &self.destinations {
            validate_destination("destinations", destination)?;
        }
        let mut destinations = std::collections::BTreeSet::new();
        for destination in &self.destinations {
            if !destinations.insert(destination.as_str()) {
                return Err(ValidationError::invalid(
                    "destinations",
                    "must not repeat a destination",
                ));
            }
        }
        let mut kinds = std::collections::BTreeSet::new();
        for kind in &self.kinds {
            if !kinds.insert(*kind) {
                return Err(ValidationError::invalid(
                    "kinds",
                    "must not repeat a request kind",
                ));
            }
        }
        let mut actions = std::collections::BTreeSet::new();
        for action in &self.actions {
            if !actions.insert(*action) {
                return Err(ValidationError::invalid(
                    "actions",
                    "must not repeat an action",
                ));
            }
        }
        Ok(())
    }

    /// L'insieme che non concede nulla: nessuna destinazione, nessun tipo,
    /// nessuna azione e classe `high` per prudenza. È quello con cui conferma
    /// la console della CLI, che non sceglie permessi.
    pub fn none() -> Self {
        Self {
            max_class: crate::surface_b::RiskClass::High,
            destinations: Vec::new(),
            kinds: Vec::new(),
            actions: Vec::new(),
        }
    }
}

/// Conferma o rifiuto locale dell'associazione proposta.
///
/// Da AD-071 una accettazione porta i `grants` con cui l'associazione nasce:
/// il clic di conferma è la conferma esplicita dell'ampliamento (ADR-035) e il
/// daemon non ne inventa uno. Un rifiuto non li porta.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingConfirm {
    /// Identificativo della finestra a cui la decisione si riferisce.
    pub pairing_id: String,
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grants: Option<GrantSet>,
}

impl PairingConfirm {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let confirm = Self {
            pairing_id: reader.take("pairingId")?,
            accepted: reader.take("accepted")?,
            grants: reader.take_optional("grants")?,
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
        match (&self.grants, self.accepted) {
            (None, true) => {
                return Err(ValidationError::invalid(
                    "grants",
                    "is required to accept: the association is born with these grants",
                ));
            }
            (Some(_), false) => {
                return Err(ValidationError::invalid(
                    "grants",
                    "is only used by an acceptance",
                ));
            }
            (Some(grants), true) => grants.validate()?,
            (None, false) => {}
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

/// Annullamento della finestra di pairing corrente dal computer (AD-070). Non
/// ha campi: è la finestra che il rapporto dichiara. La risposta è il
/// `pairingStatusReport` dopo l'annullamento.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct CancelPairing {}

impl CancelPairing {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        reader.ensure_empty()?;
        Ok(Self {})
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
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
    /// Il telefono porta la chiave di una voce già attiva (AD-070): va revocata
    /// dal computer prima di associarlo di nuovo. Il rapporto porta il
    /// conflitto.
    AlreadyPaired,
    /// La finestra è stata annullata da questo computer (`cancelPairing`,
    /// AD-070).
    Cancelled,
}

/// Richiesta dell'elenco dei controller associati (D14). Non ha campi.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ListControllers {}

impl ListControllers {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        reader.ensure_empty()?;
        Ok(Self {})
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Elenco dei controller del registro (D14).
///
/// Porta soltanto ciò che l'amministrazione locale mostra: nome, stato, grant
/// e l'impronta della chiave. Non porta mai la chiave pubblica intera né la
/// credenziale del relay: le voci rifiutano ogni campo sconosciuto. Da N2
/// (AD-059) ogni voce porta le azioni concesse, soltanto quando non sono
/// vuote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControllerList {
    /// Revisione complessiva dei grant del registro.
    pub grant_revision: u64,
    /// Voci in ordine di identificativo, al più
    /// [`limits::MAX_LISTED_CONTROLLERS`].
    pub controllers: Vec<ControllerView>,
    /// Vero quando il registro conteneva voci che non sono state elencate.
    pub truncated: bool,
}

impl ControllerList {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let list = Self {
            grant_revision: reader.take("grantRevision")?,
            controllers: reader.take("controllers")?,
            truncated: reader.take("truncated")?,
        };
        reader.ensure_empty()?;
        Ok(list)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        const FIELD: &str = "controllers";
        limits::check_len(
            FIELD,
            self.controllers.len(),
            limits::MAX_LISTED_CONTROLLERS,
        )?;
        let mut previous: Option<&str> = None;
        for controller in &self.controllers {
            controller.validate(self.grant_revision)?;
            if previous.is_some_and(|id| id >= controller.controller_id.as_str()) {
                return Err(ValidationError::invalid(
                    FIELD,
                    "must list distinct controller identifiers in ascending order",
                ));
            }
            previous = Some(controller.controller_id.as_str());
        }
        Ok(())
    }
}

/// Voce di [`ControllerList`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ControllerView {
    pub controller_id: String,
    /// Nome scelto localmente, da 1 a 64 caratteri senza controlli.
    pub name: String,
    pub state: ControllerViewState,
    /// Revisione dei grant della voce, non superiore a `grantRevision`.
    pub revision: u64,
    pub max_class: crate::surface_b::RiskClass,
    /// Destinazioni visibili (`hub`, `project:<id>`, `session:<id>`), al più
    /// [`limits::MAX_LISTED_DESTINATIONS`].
    pub destinations: Vec<String>,
    /// Numero totale di destinazioni della voce: supera la lunghezza di
    /// `destinations` quando l'elenco è stato accorciato.
    pub destination_count: u64,
    /// Tipi di richiesta ammessi, distinti.
    pub kinds: Vec<crate::surface_b::RequestKind>,
    /// Azioni concesse che non sono decisioni su una richiesta dell'agente
    /// (N2, AD-059), distinte. Il campo viaggia soltanto quando l'insieme non
    /// è vuoto: una voce senza azioni resta byte per byte quella di D14.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<crate::surface_b::ControllerAction>,
    /// Impronta della chiave pubblica fissata dal pairing, `SHA-256[..8]` in
    /// 16 esadecimali minuscoli; assente per le voci senza chiave.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    /// Prima consegna sul canale, in millisecondi dall'epoca Unix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_contact_ms: Option<u64>,
    /// Quando una voce `pending` viene revocata se il telefono non si presenta
    /// (AD-070), in millisecondi dall'epoca Unix; assente in ogni altro stato.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_expires_at_ms: Option<u64>,
}

impl ControllerView {
    fn validate(&self, grant_revision: u64) -> Result<(), ValidationError> {
        limits::validate_identifier("controllers.controllerId", &self.controller_id)?;
        validate_display_name("controllers.name", &self.name)?;
        match self.state {
            ControllerViewState::Pending => {
                if self.controller_id == "local-test" || self.fingerprint.is_none() {
                    return Err(ValidationError::invalid(
                        "controllers.state",
                        "only a paired phone can be pending",
                    ));
                }
                if self.first_contact_ms.is_some() {
                    return Err(ValidationError::invalid(
                        "controllers.firstContactMs",
                        "a pending phone has no first contact",
                    ));
                }
                if self.pending_expires_at_ms.is_none_or(|value| value == 0) {
                    return Err(ValidationError::invalid(
                        "controllers.pendingExpiresAtMs",
                        "is required while the phone is pending",
                    ));
                }
            }
            ControllerViewState::Active | ControllerViewState::Revoked => {
                if self.pending_expires_at_ms.is_some() {
                    return Err(ValidationError::invalid(
                        "controllers.pendingExpiresAtMs",
                        "is only used while the phone is pending",
                    ));
                }
            }
        }
        if self.revision > grant_revision {
            return Err(ValidationError::invalid(
                "controllers.revision",
                "must not exceed the grant revision of the registry",
            ));
        }
        limits::check_len(
            "controllers.destinations",
            self.destinations.len(),
            limits::MAX_LISTED_DESTINATIONS,
        )?;
        let listed = u64::try_from(self.destinations.len()).unwrap_or(u64::MAX);
        if self.destination_count < listed {
            return Err(ValidationError::invalid(
                "controllers.destinationCount",
                "must count at least the listed destinations",
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        for destination in &self.destinations {
            validate_destination("controllers.destinations", destination)?;
            if !seen.insert(destination.as_str()) {
                return Err(ValidationError::invalid(
                    "controllers.destinations",
                    "must not repeat a destination",
                ));
            }
        }
        let mut kinds = std::collections::BTreeSet::new();
        for kind in &self.kinds {
            if !kinds.insert(*kind) {
                return Err(ValidationError::invalid(
                    "controllers.kinds",
                    "must not repeat a request kind",
                ));
            }
        }
        let mut actions = std::collections::BTreeSet::new();
        for action in &self.actions {
            if !actions.insert(*action) {
                return Err(ValidationError::invalid(
                    "controllers.actions",
                    "must not repeat an action",
                ));
            }
        }
        if let Some(fingerprint) = &self.fingerprint
            && !is_lower_hex(fingerprint, 16)
        {
            return Err(ValidationError::invalid(
                "controllers.fingerprint",
                "must contain 16 lowercase hexadecimal characters",
            ));
        }
        if self.first_contact_ms == Some(0) {
            return Err(ValidationError::invalid(
                "controllers.firstContactMs",
                "must be later than the epoch",
            ));
        }
        Ok(())
    }
}

/// Stato di un controller nell'elenco.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ControllerViewState {
    Active,
    /// Associato, in attesa del primo contatto del telefono (AD-070): scade
    /// da solo.
    Pending,
    Revoked,
}

impl ControllerViewState {
    /// Nome wire dello stato, come compare in `controllerList`.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Pending => "pending",
            Self::Revoked => "revoked",
        }
    }
}

/// Revoca di un controller nel daemon in esecuzione (D14).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RevokeController {
    pub controller_id: String,
}

impl RevokeController {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let revoke = Self {
            controller_id: reader.take("controllerId")?,
        };
        reader.ensure_empty()?;
        Ok(revoke)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        limits::validate_identifier("controllerId", &self.controller_id)
    }
}

/// Revoca applicata, oppure già in vigore quando `changed` è falso.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControllerRevoked {
    pub controller_id: String,
    /// Falso quando la voce era già revocata: nulla è stato scritto.
    pub changed: bool,
    /// Revisione complessiva dei grant dopo la richiesta.
    pub grant_revision: u64,
}

impl ControllerRevoked {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let revoked = Self {
            controller_id: reader.take("controllerId")?,
            changed: reader.take("changed")?,
            grant_revision: reader.take("grantRevision")?,
        };
        reader.ensure_empty()?;
        Ok(revoked)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        limits::validate_identifier("controllerId", &self.controller_id)?;
        check_changed_revision(self.changed, self.grant_revision)
    }
}

/// Rifiuto di una richiesta sui controller (D14).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControllerError {
    pub code: ControllerErrorCode,
    pub detail: String,
}

impl ControllerError {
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

/// Motivo di un rifiuto sui controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ControllerErrorCode {
    /// Nessuna voce con quell'identificativo.
    UnknownController,
    /// La voce non si amministra da questo canale: il controller di prova
    /// locale si disattiva con il daemon fermo.
    Unsupported,
    /// Il processo non serve l'amministrazione dei controller, oppure l'hub
    /// si è bloccato.
    Unavailable,
    /// L'hub non ha risposto entro lo scambio: l'esito non è noto e va
    /// verificato con un nuovo elenco.
    Timeout,
    /// Guasto interno nella lettura o nella scrittura del registro.
    Internal,
    /// `setControllerGrants` che amplia i grant senza la conferma esplicita
    /// (AD-071): nulla è scritto.
    ConfirmationRequired,
}

impl ControllerErrorCode {
    /// Nome wire del codice, come compare in `controllerError`.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::UnknownController => "unknownController",
            Self::Unsupported => "unsupported",
            Self::Unavailable => "unavailable",
            Self::Timeout => "timeout",
            Self::Internal => "internal",
            Self::ConfirmationRequired => "confirmationRequired",
        }
    }
}

/// Cambio dei grant di un telefono con il daemon in esecuzione (AD-071): ciò
/// che `totum controllers grants` scrive a daemon fermo. L'intero insieme dei
/// grant è riscritto, come dalla CLI. La conferma esplicita che ampliare i
/// grant richiede (ADR-035) arriva nel documento: senza, un ampliamento è
/// rifiutato con `confirmationRequired` e nulla è scritto.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetControllerGrants {
    pub controller_id: String,
    pub grants: GrantSet,
    /// La conferma esplicita dell'utente su questo computer.
    pub confirmed: bool,
}

impl SetControllerGrants {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let request = Self {
            controller_id: reader.take("controllerId")?,
            grants: reader.take("grants")?,
            confirmed: reader.take("confirmed")?,
        };
        reader.ensure_empty()?;
        Ok(request)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        limits::validate_identifier("controllerId", &self.controller_id)?;
        self.grants.validate()
    }
}

/// Grant applicati, oppure già in vigore quando `changed` è falso (AD-071).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControllerGrantsSet {
    pub controller_id: String,
    /// Falso quando i grant erano già quelli: nulla è stato scritto.
    pub changed: bool,
    /// Revisione complessiva dei grant dopo la richiesta.
    pub grant_revision: u64,
}

impl ControllerGrantsSet {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let applied = Self {
            controller_id: reader.take("controllerId")?,
            changed: reader.take("changed")?,
            grant_revision: reader.take("grantRevision")?,
        };
        reader.ensure_empty()?;
        Ok(applied)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        limits::validate_identifier("controllerId", &self.controller_id)?;
        check_changed_revision(self.changed, self.grant_revision)
    }
}

/// Nuovo nome di un telefono con il daemon in esecuzione (AD-071): ciò che
/// `totum controllers rename` scrive a daemon fermo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameController {
    pub controller_id: String,
    /// Nome scelto localmente, da 1 a 64 caratteri senza controlli.
    pub name: String,
}

impl RenameController {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let request = Self {
            controller_id: reader.take("controllerId")?,
            name: reader.take("name")?,
        };
        reader.ensure_empty()?;
        Ok(request)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        limits::validate_identifier("controllerId", &self.controller_id)?;
        validate_display_name("name", &self.name)
    }
}

/// Nome applicato, oppure era già quello quando `changed` è falso (AD-071).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControllerRenamed {
    pub controller_id: String,
    /// Falso quando il nome era già quello: nulla è stato scritto.
    pub changed: bool,
    /// Revisione complessiva dei grant dopo la richiesta.
    pub grant_revision: u64,
}

impl ControllerRenamed {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let applied = Self {
            controller_id: reader.take("controllerId")?,
            changed: reader.take("changed")?,
            grant_revision: reader.take("grantRevision")?,
        };
        reader.ensure_empty()?;
        Ok(applied)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        limits::validate_identifier("controllerId", &self.controller_id)?;
        check_changed_revision(self.changed, self.grant_revision)
    }
}

/// Una modifica che ha cambiato qualcosa fa avanzare la revisione del
/// registro: è la regola comune alle risposte di revoca, grant e nome.
fn check_changed_revision(changed: bool, grant_revision: u64) -> Result<(), ValidationError> {
    if changed && grant_revision == 0 {
        return Err(ValidationError::invalid(
            "grantRevision",
            "a change that was applied advances the revision",
        ));
    }
    Ok(())
}

/// Richiesta dell'elenco locale dei progetti consentiti, con il daemon in
/// esecuzione (N7, AD-059). Non ha campi, e un campo sconosciuto è rifiutato.
///
/// Non si chiama `listProjects` come la richiesta del controller (N1) perché
/// è un altro documento: il controller riceve il `projectList` senza percorsi,
/// l'amministrazione locale riceve [`LocalProjectList`] con i percorsi, che
/// restano sul computer. La prova di accettazione di N1 fissa che
/// `listProjects` non esiste su questa superficie.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ListLocalProjects {}

impl ListLocalProjects {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        reader.ensure_empty()?;
        Ok(Self {})
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Elenco locale dei progetti consentiti (N7): ciò che `totum projects`
/// mostra, letto dal daemon in esecuzione — identificativo, etichetta e
/// percorso della cartella.
///
/// È l'unico documento dell'amministrazione locale che porta i percorsi, che
/// restano sul computer: al telefono va il `projectList` della superficie B.
/// Le voci sono in ordine di identificativo e al più
/// [`limits::MAX_LISTED_PROJECTS`], e rifiutano ogni campo sconosciuto.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalProjectList {
    /// Revisione dell'elenco: quante modifiche sono state applicate; zero
    /// finché nessun documento esiste.
    pub revision: u64,
    pub projects: Vec<LocalProject>,
    /// Vero quando l'elenco conteneva voci che non sono state elencate.
    pub truncated: bool,
}

impl LocalProjectList {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let list = Self {
            revision: reader.take("revision")?,
            projects: reader.take("projects")?,
            truncated: reader.take("truncated")?,
        };
        reader.ensure_empty()?;
        Ok(list)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        const FIELD: &str = "projects";
        limits::check_len(FIELD, self.projects.len(), limits::MAX_LISTED_PROJECTS)?;
        let mut previous: Option<&str> = None;
        for project in &self.projects {
            limits::validate_identifier("projects.projectId", &project.project_id)?;
            limits::validate_short_text("projects.label", &project.label)?;
            limits::validate_cwd("projects.path", &project.path)?;
            if previous.is_some_and(|id| id >= project.project_id.as_str()) {
                return Err(ValidationError::invalid(
                    FIELD,
                    "must list distinct project identifiers in ascending order",
                ));
            }
            previous = Some(project.project_id.as_str());
        }
        Ok(())
    }
}

/// Voce di [`LocalProjectList`]: una cartella dell'elenco locale.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalProject {
    /// `prj.` più 16 esadecimali minuscoli, come nell'elenco locale.
    pub project_id: String,
    /// L'etichetta che il telefono vede, da 1 a 256 caratteri senza controlli.
    pub label: String,
    /// Il percorso canonico della cartella: assoluto, al più 4096 byte e senza
    /// NUL. Sta solo qui, verso l'amministrazione locale.
    pub path: String,
}

/// Aggiunta di una cartella ai progetti consentiti, con il daemon in
/// esecuzione (N7, AD-059): ciò che `totum projects add` scrive a daemon
/// fermo. Un campo sconosciuto è rifiutato.
///
/// È servita a qualunque peer che superi la verifica dell'account già valida
/// per il canale: non introduce un'autorizzazione nuova. Il daemon risolve la
/// cartella come fa la libreria — canonica, esistente — e applica la modifica
/// subito, senza riavviarsi.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddProject {
    /// La cartella da aggiungere: assoluta, al più 4096 byte e senza NUL. Il
    /// daemon la risolve in forma canonica e rifiuta una cartella che non c'è.
    pub path: String,
    /// Etichetta facoltativa, da 1 a 256 caratteri senza controlli; senza, vale
    /// il nome della cartella.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// La conferma esplicita: aggiungere è un ampliamento — da quella cartella
    /// un telefono può avviare un agente — e senza conferma nulla è scritto.
    pub confirmed: bool,
}

impl AddProject {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let add = Self {
            path: reader.take("path")?,
            label: reader.take_optional("label")?,
            confirmed: reader.take("confirmed")?,
        };
        reader.ensure_empty()?;
        Ok(add)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        limits::validate_cwd("path", &self.path)?;
        if let Some(label) = &self.label {
            limits::validate_short_text("label", label)?;
        }
        Ok(())
    }
}

/// Aggiunta applicata, oppure già in vigore quando `changed` è falso (N7).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAdded {
    pub project_id: String,
    /// Falso quando la cartella era già in elenco: nulla è stato scritto.
    pub changed: bool,
    /// Revisione dell'elenco dopo la richiesta.
    pub revision: u64,
}

impl ProjectAdded {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let added = Self {
            project_id: reader.take("projectId")?,
            changed: reader.take("changed")?,
            revision: reader.take("revision")?,
        };
        reader.ensure_empty()?;
        Ok(added)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        validate_change(&self.project_id, self.changed, self.revision)
    }
}

/// Rimozione di una cartella dai progetti consentiti, con il daemon in
/// esecuzione (N7): ciò che `totum projects remove` scrive a daemon fermo.
/// Non richiede conferma, perché toglie capacità.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveProject {
    pub project_id: String,
}

impl RemoveProject {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let remove = Self {
            project_id: reader.take("projectId")?,
        };
        reader.ensure_empty()?;
        Ok(remove)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        limits::validate_identifier("projectId", &self.project_id)
    }
}

/// Rimozione applicata, oppure nulla da togliere quando `changed` è falso.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRemoved {
    pub project_id: String,
    /// Falso quando il progetto non era in elenco: nulla è stato scritto.
    pub changed: bool,
    /// Revisione dell'elenco dopo la richiesta.
    pub revision: u64,
}

impl ProjectRemoved {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let removed = Self {
            project_id: reader.take("projectId")?,
            changed: reader.take("changed")?,
            revision: reader.take("revision")?,
        };
        reader.ensure_empty()?;
        Ok(removed)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        validate_change(&self.project_id, self.changed, self.revision)
    }
}

/// Una modifica applicata avanza la revisione, che non è mai nulla.
fn validate_change(project_id: &str, changed: bool, revision: u64) -> Result<(), ValidationError> {
    limits::validate_identifier("projectId", project_id)?;
    if changed && revision == 0 {
        return Err(ValidationError::invalid(
            "revision",
            "a change that was applied advances the revision",
        ));
    }
    Ok(())
}

/// Rifiuto di una richiesta sui progetti consentiti (N7).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectError {
    pub code: ProjectErrorCode,
    pub detail: String,
}

impl ProjectError {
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

/// Motivo di un rifiuto sui progetti consentiti.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProjectErrorCode {
    /// `addProject` senza conferma: nulla è scritto.
    ConfirmationRequired,
    /// La cartella o l'etichetta non sono state accettate — non assoluta, che
    /// non c'è, fuori forma — oppure l'elenco è pieno.
    InvalidPayload,
    /// Il processo non amministra i progetti, oppure il thread dell'hub è
    /// terminato.
    Unavailable,
    /// L'hub non ha risposto entro lo scambio: l'esito non è noto e va
    /// verificato con un nuovo elenco.
    Timeout,
    /// Lettura o scrittura dell'elenco fallita.
    Internal,
}

impl ProjectErrorCode {
    /// Nome wire del codice, come compare in `projectError`.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::ConfirmationRequired => "confirmationRequired",
            Self::InvalidPayload => "invalidPayload",
            Self::Unavailable => "unavailable",
            Self::Timeout => "timeout",
            Self::Internal => "internal",
        }
    }
}

/// Richiesta di arresto ordinato del daemon residente (D15, AD-051). Non ha
/// campi, e un campo sconosciuto è rifiutato.
///
/// È servita a qualunque peer che superi la verifica dell'account già valida
/// per il canale: non introduce un'autorizzazione nuova.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct AdminShutdown {}

impl AdminShutdown {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        reader.ensure_empty()?;
        Ok(Self {})
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Risposta a [`AdminShutdown`]: l'arresto ordinato è iniziato. Non ha campi,
/// e un campo sconosciuto è rifiutato.
///
/// È scritta e svuotata prima che l'arresto chiuda i listener; una seconda
/// richiesta arrivata mentre l'arresto è in corso riceve la stessa risposta.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ShutdownAccepted {}

impl ShutdownAccepted {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        reader.ensure_empty()?;
        Ok(Self {})
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Stato del log del daemon residente in uno `statusReport` (D16): aperto e
/// scrivibile, oppure non aperto perché l'apertura è fallita. Non dice nulla
/// dei record: si leggono con `readLog`.
///
/// Sul filo è `{ "state": "available" }` oppure `{ "state": "unavailable" }`,
/// chiuso ai campi sconosciuti in entrambe le varianti: un conteggio o un
/// percorso non hanno un campo dove stare.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LogSummary {
    /// Il processo possiede il log e vi scrive.
    Available,
    /// L'apertura è fallita: il processo gira senza log e `readLog` risponde
    /// `logUnavailable`.
    Unavailable,
}

/// Forma wire dello stato del log: un oggetto con il solo campo `state`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LogSummaryWire {
    state: LogState,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
enum LogState {
    Available,
    Unavailable,
}

impl<'de> Deserialize<'de> for LogSummary {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        // La deserializzazione passa da un oggetto chiuso: un'enumerazione
        // con tag interno lascerebbe passare i campi sconosciuti accanto a
        // una variante senza campi.
        match LogSummaryWire::deserialize(deserializer)?.state {
            LogState::Available => Ok(Self::Available),
            LogState::Unavailable => Ok(Self::Unavailable),
        }
    }
}

/// Richiesta di lettura del log del daemon residente (D16).
///
/// I due campi sono facoltativi: assenti valgono [`limits::DEFAULT_LOG_RECORDS`]
/// record e livello minimo `info`. Un campo sconosciuto è rifiutato.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadLog {
    /// Quanti record restituire al più, da 1 a [`limits::MAX_LOG_RECORDS`]:
    /// sempre gli ultimi, dal più vecchio al più recente.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Livello minimo dei record restituiti; il filtro viene applicato prima
    /// del limite, così `limit` conta soltanto i record che lo superano.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_level: Option<LogMinLevel>,
}

impl ReadLog {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let request = Self {
            limit: reader.take_optional("limit")?,
            min_level: reader.take_optional("minLevel")?,
        };
        reader.ensure_empty()?;
        Ok(request)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        if !matches!(self.limit, None | Some(1..=limits::MAX_LOG_RECORDS)) {
            return Err(ValidationError::invalid(
                "limit",
                format!("must be between 1 and {}", limits::MAX_LOG_RECORDS),
            ));
        }
        Ok(())
    }
}

/// Livello minimo richiesto a un `readLog` (D16). `debug` non si può chiedere:
/// i record `debug` non vengono mai restituiti.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogMinLevel {
    Info,
    Warn,
    Error,
}

impl LogMinLevel {
    /// Nome wire del livello minimo, come compare in `minLevel`.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// Livello di un record del log, dal più severo al meno severo (D16): è
/// l'ordine con cui `readLog` confronta il record con `minLevel`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
}

impl LogLevel {
    /// Nome wire del livello, come compare nel record.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
        }
    }

    /// Vero se il livello è almeno `minimum` per severità.
    pub fn at_least(self, minimum: LogMinLevel) -> bool {
        self <= match minimum {
            LogMinLevel::Info => Self::Info,
            LogMinLevel::Warn => Self::Warn,
            LogMinLevel::Error => Self::Error,
        }
    }
}

/// Record del log letto dal daemon residente (D16): tempo, livello, codice
/// stabile e al più cinque identificativi opachi.
///
/// La voce è chiusa ai campi sconosciuti, come il record su disco di D10:
/// prompt, transcript, percorsi, token e impronte non hanno un campo dove
/// stare, e un documento che li portasse viene rifiutato.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogRecord {
    /// Millisecondi dall'epoca Unix, dal clock dell'hub.
    pub timestamp_ms: u64,
    pub level: LogLevel,
    /// Codice stabile dell'evento: minuscole, cifre, `.`, `-` e `_`.
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

impl LogRecord {
    fn validate(&self) -> Result<(), ValidationError> {
        limits::validate_log_code("records.code", &self.code)?;
        for (field, id) in [
            ("records.session", &self.session),
            ("records.request", &self.request),
            ("records.controller", &self.controller),
            ("records.adapter", &self.adapter),
            ("records.project", &self.project),
        ] {
            if let Some(id) = id {
                limits::validate_identifier(field, id)?;
            }
        }
        Ok(())
    }
}

/// Risposta a [`ReadLog`] (D16): gli ultimi record conservati che superano il
/// livello minimo, dal più vecchio al più recente.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogRecords {
    /// Al più [`limits::MAX_LOG_RECORDS`] voci, e comunque entro il limite di
    /// un messaggio.
    pub records: Vec<LogRecord>,
    /// Vero quando il log conservava altri record che superano il filtro e
    /// che non sono stati elencati, per `limit` o per il limite del messaggio.
    pub truncated: bool,
}

impl LogRecords {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        let records = Self {
            records: reader.take("records")?,
            truncated: reader.take("truncated")?,
        };
        reader.ensure_empty()?;
        Ok(records)
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        limits::check_len(
            "records",
            self.records.len(),
            limits::MAX_LOG_RECORDS as usize,
        )?;
        for record in &self.records {
            record.validate()?;
        }
        Ok(())
    }
}

/// Rifiuto di una lettura del log (D16).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogError {
    pub code: LogErrorCode,
    pub detail: String,
}

impl LogError {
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

/// Motivo di un rifiuto della lettura del log.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LogErrorCode {
    /// Il log non è disponibile: l'apertura è fallita oppure i file non sono
    /// leggibili in questo processo.
    LogUnavailable,
}

impl LogErrorCode {
    /// Nome wire del codice, come compare in `logError`.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::LogUnavailable => "logUnavailable",
        }
    }
}

/// Regola dei nomi mostrati: da 1 a 64 caratteri, nessun carattere di
/// controllo.
fn validate_display_name(field: &str, name: &str) -> Result<(), ValidationError> {
    if name.is_empty() || name.chars().count() > 64 {
        return Err(ValidationError::invalid(
            field,
            "must contain between 1 and 64 characters",
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(ValidationError::invalid(
            field,
            "contains a control character",
        ));
    }
    Ok(())
}

/// Destinazione di un grant: `hub`, `project:<id>` o `session:<id>`, col
/// nome del campo che la contiene.
fn validate_destination(field: &str, destination: &str) -> Result<(), ValidationError> {
    if destination == "hub" {
        return Ok(());
    }
    let id = destination
        .strip_prefix("project:")
        .or_else(|| destination.strip_prefix("session:"))
        .ok_or_else(|| {
            ValidationError::invalid(field, "must be hub, project:<id> or session:<id>")
        })?;
    limits::validate_identifier(field, id)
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
