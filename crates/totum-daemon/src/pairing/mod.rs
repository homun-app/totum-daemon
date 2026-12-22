//! Record persistito, cerimonia e commit del pairing (D12).
//!
//! Il pairing associa un controller all'hub con una cerimonia locale
//! ([`docs/d12-pairing.md`](../../../docs/d12-pairing.md)). Questo modulo
//! possiede il documento `pairing.json`, le transizioni ammesse fra gli stati,
//! la scadenza della finestra e il conteggio dei tentativi; da P2
//! [`ceremony`] aggiunge la cerimonia SPAKE2+ con il canale provvisorio e il
//! codice di verifica, sempre come libreria e senza trasporto, e da P3
//! [`commit`] scrive l'associazione nel registro con l'esito servito e
//! [`flow`] guida il canale di prova su flussi di testo.
//!
//! Regole:
//!
//! - un record assente significa nessun pairing; un nuovo pairing è ammesso
//!   soltanto da assente o da uno stato terminale (`confirmed`, `closed`,
//!   `expired`, `cancelled`); con `open`, `proposed` o `committing` il rifiuto
//!   è `notOpen`;
//! - la finestra dura [`TTL_MS`] e la scadenza è persistita: una challenge
//!   scaduta non torna valida dopo un riavvio. La scadenza è valutata nella
//!   stessa chiamata che decide la transizione, prima di applicarla;
//! - `committing` non scade: la conferma locale è già avvenuta e la gara fra
//!   commit e scadenza si risolve nel passo che apre il commit (G6);
//! - `confirmed` non scade con il tempo: l'esito resta servito finché un nuovo
//!   pairing non sostituisce il record;
//! - al più [`MAX_ATTEMPTS`] tentativi falliti per finestra; il conteggio è
//!   persistito e non si azzera;
//! - lo stato terminale di una seconda conferma o di un annullamento è
//!   `alreadyResolved` con lo stato corrente, non un errore di trasporto;
//! - dal passo P2 di D13 il record è schema 2: la proposta porta la chiave
//!   pubblica compressa del controller (33 byte, 66 esadecimali minuscoli), da
//!   cui deriva l'impronta, e lo stato `closed` è terminale come `confirmed`.
//!   [`Record::close`] porta a `closed` un record confermato quando la prima
//!   consegna sul canale è persistita (D13 P3); un record già `closed` non
//!   cambia e ogni altro stato resta intatto;
//! - il documento schema 1 di D12 resta leggibile: la proposta senza chiave è
//!   accettata in lettura e ogni scrittura passa allo schema corrente;
//! - da AD-071 il record è schema 3: da `committing` in poi porta i grant
//!   scelti alla conferma ([`Record::begin_commit`]), così una riconciliazione
//!   dopo un riavvio crea la voce con i permessi confermati e non con l'insieme
//!   vuoto. Un documento schema 1 o 2 si legge senza grant — un record
//!   `committing` di quelle versioni si riconcilia con [`ControllerGrants::none`]
//!   — e non può portare il campo;
//! - il modulo non genera chiavi, non deriva chiavi e non verifica MAC. Le
//!   transizioni ricevono l'istante corrente dal chiamante e non leggono
//!   orologi impliciti.
//!
//! La persistenza (temporaneo 0600, sincronizzazione, sostituzione atomica e
//! limite di 64 KiB) è in [`store`].

use std::error::Error;
use std::fmt;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::controller_registry::{ControllerGrants, MAX_NAME_CHARS};
use crate::platform::{self, PlatformError};

pub mod ceremony;
pub mod commit;
pub mod endpoint;
pub mod flow;
mod store;

pub use store::{Durability, load, save};

/// Nome del file del record nella radice di stato.
pub const PAIRING_FILE: &str = "pairing.json";
/// Versione dello schema scritta da AD-071.
pub const SCHEMA_VERSION: u64 = 3;
/// Versione dello schema 2 scritta dal passo P2 di D13, ancora leggibile.
const STORED_V2_SCHEMA_VERSION: u64 = 2;
/// Versione dello schema 1 scritto da D12, ancora leggibile.
const STORED_V1_SCHEMA_VERSION: u64 = 1;
/// Limite di lettura del documento.
pub const MAX_DOCUMENT_BYTES: u64 = 64 * 1024;
/// Durata della finestra di pairing: 120 secondi.
pub const TTL_MS: u64 = 120_000;
/// Tentativi falliti ammessi per finestra.
pub const MAX_ATTEMPTS: u32 = 5;
/// Lunghezza del pairing ID in byte (32 esadecimali minuscoli).
pub const PAIRING_ID_BYTES: usize = 16;
/// Lunghezza della challenge in byte (64 esadecimali minuscoli).
pub const CHALLENGE_BYTES: usize = 32;
/// Lunghezza del sale del rafforzamento in byte.
pub const SALT_BYTES: usize = 16;
/// Lunghezza dell'impronta del controller in byte (16 esadecimali minuscoli).
pub const FINGERPRINT_BYTES: usize = 8;
/// Lunghezza della chiave pubblica compressa del controller in byte (66
/// esadecimali minuscoli).
pub const PUBLIC_KEY_BYTES: usize = 33;
/// Lunghezza della nonce dell'esito in byte.
pub const OUTCOME_NONCE_BYTES: usize = 16;
/// Lunghezza del MAC dell'esito in byte.
pub const OUTCOME_MAC_BYTES: usize = 32;

/// Stato del record di pairing.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    /// Challenge emessa, in attesa del primo scambio.
    Open,
    /// Scambio riuscito, controller descritto, in attesa della conferma locale.
    Proposed,
    /// Conferma locale acquisita, esito pronto, associazione in scrittura.
    Committing,
    /// Associazione scritta, esito servito con nonce e MAC.
    Confirmed,
    /// Prima consegna sul canale persistita: stato terminale raggiunto in P3.
    Closed,
    /// Finestra scaduta senza commit.
    Expired,
    /// Annullamento locale o tentativi esauriti.
    Cancelled,
}

impl State {
    /// Nome persistito e stampato.
    pub fn as_str(self) -> &'static str {
        match self {
            State::Open => "open",
            State::Proposed => "proposed",
            State::Committing => "committing",
            State::Confirmed => "confirmed",
            State::Closed => "closed",
            State::Expired => "expired",
            State::Cancelled => "cancelled",
        }
    }

    /// Vero per `confirmed`, `closed`, `expired` e `cancelled`.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            State::Confirmed | State::Closed | State::Expired | State::Cancelled
        )
    }
}

impl fmt::Display for State {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Descrizione del controller presentata alla conferma locale.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Proposal {
    /// Identificativo opaco scelto dall'hub.
    pub id: String,
    /// Nome stampabile scelto dal controller.
    pub name: String,
    /// Impronta della chiave pubblica del controller.
    pub fingerprint: String,
    /// Chiave pubblica compressa del controller (33 byte, esadecimali
    /// minuscoli), assente soltanto nei documenti schema 1 ereditati da D12.
    /// Da qui il canale riconosce il controller e verifica la prova di
    /// possesso (D13 P2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
}

impl Proposal {
    /// Verifica identificativo, nome, impronta e, quando presente, chiave
    /// pubblica. Una proposta senza chiave resta leggibile soltanto per i
    /// documenti schema 1: [`Record::propose`] la rifiuta per le finestre
    /// nuove.
    pub fn validate(&self) -> Result<(), PairingError> {
        if !is_hex(&self.id, PAIRING_ID_BYTES) {
            return Err(PairingError::Invalid {
                detail: format!(
                    "identificativo {:?} fuori dal formato di {} cifre esadecimali minuscole",
                    self.id,
                    PAIRING_ID_BYTES * 2
                ),
            });
        }
        let count = self.name.chars().count();
        if count == 0 || count > MAX_NAME_CHARS {
            return Err(PairingError::Invalid {
                detail: format!("nome vuoto o oltre {MAX_NAME_CHARS} caratteri"),
            });
        }
        if self.name.chars().any(char::is_control) {
            return Err(PairingError::Invalid {
                detail: "il nome contiene caratteri di controllo".to_owned(),
            });
        }
        if !is_hex(&self.fingerprint, FINGERPRINT_BYTES) {
            return Err(PairingError::Invalid {
                detail: format!(
                    "impronta {:?} fuori dal formato di {} cifre esadecimali minuscole",
                    self.fingerprint,
                    FINGERPRINT_BYTES * 2
                ),
            });
        }
        if let Some(public_key) = &self.public_key {
            if !is_hex(public_key, PUBLIC_KEY_BYTES) {
                return Err(PairingError::Invalid {
                    detail: format!(
                        "chiave pubblica {:?} fuori dal formato di {} cifre esadecimali minuscole",
                        public_key,
                        PUBLIC_KEY_BYTES * 2
                    ),
                });
            }
            if !matches!(&public_key[..2], "02" | "03") {
                return Err(PairingError::Invalid {
                    detail: "chiave pubblica senza prefisso 02 o 03 della forma compressa"
                        .to_owned(),
                });
            }
            let digest = Sha256::digest(hex_bytes(public_key));
            if hex_lower(&digest[..FINGERPRINT_BYTES]) != self.fingerprint {
                return Err(PairingError::Invalid {
                    detail: "impronta incoerente con la chiave pubblica".to_owned(),
                });
            }
        }
        Ok(())
    }
}

/// Esito di un pairing confermato: nonce e MAC di 32 byte.
///
/// In P1 il valore è persistito e convalidato nella forma; da P3 la nonce è
/// scelta dal controller nel payload del canale provvisorio e il MAC è
/// `HMAC-SHA256` con la chiave di recupero derivata dalla cerimonia, calcolato
/// una sola volta prima del commit e soltanto conservato.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Outcome {
    /// Nonce scelta dal controller e legata all'esito.
    pub nonce: String,
    /// MAC della risposta.
    pub mac: String,
}

impl Outcome {
    /// Verifica la forma: nonce di 16 byte e MAC di 32 byte, esadecimali
    /// minuscoli.
    pub fn validate(&self) -> Result<(), PairingError> {
        if !is_hex(&self.nonce, OUTCOME_NONCE_BYTES) {
            return Err(PairingError::Invalid {
                detail: format!(
                    "nonce {:?} fuori dal formato di {} cifre esadecimali minuscole",
                    self.nonce,
                    OUTCOME_NONCE_BYTES * 2
                ),
            });
        }
        if !is_hex(&self.mac, OUTCOME_MAC_BYTES) {
            return Err(PairingError::Invalid {
                detail: format!(
                    "MAC {:?} fuori dal formato di {} cifre esadecimali minuscole",
                    self.mac,
                    OUTCOME_MAC_BYTES * 2
                ),
            });
        }
        Ok(())
    }
}

/// Record del pairing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    pairing_id: String,
    state: State,
    challenge: String,
    salt: String,
    expires_at_ms: u64,
    attempts: u32,
    controller: Option<Proposal>,
    outcome: Option<Outcome>,
    grants: Option<ControllerGrants>,
}

impl Record {
    /// Apre una finestra con materiale casuale della sorgente di sistema.
    pub fn start(now_ms: u64) -> Result<Self, PairingError> {
        let mut material = [0u8; PAIRING_ID_BYTES + CHALLENGE_BYTES + SALT_BYTES];
        platform::random_bytes(&mut material).map_err(PairingError::Entropy)?;
        let mut pairing_id = [0u8; PAIRING_ID_BYTES];
        pairing_id.copy_from_slice(&material[..PAIRING_ID_BYTES]);
        let mut challenge = [0u8; CHALLENGE_BYTES];
        challenge.copy_from_slice(&material[PAIRING_ID_BYTES..PAIRING_ID_BYTES + CHALLENGE_BYTES]);
        let mut salt = [0u8; SALT_BYTES];
        salt.copy_from_slice(&material[PAIRING_ID_BYTES + CHALLENGE_BYTES..]);
        Self::start_with(now_ms, pairing_id, challenge, salt)
    }

    /// Apre una finestra con materiale esplicito, già estratto dal chiamante.
    pub fn start_with(
        now_ms: u64,
        pairing_id: [u8; PAIRING_ID_BYTES],
        challenge: [u8; CHALLENGE_BYTES],
        salt: [u8; SALT_BYTES],
    ) -> Result<Self, PairingError> {
        let expires_at_ms = now_ms
            .checked_add(TTL_MS)
            .ok_or(PairingError::ClockOverflow)?;
        Ok(Self {
            pairing_id: hex_lower(&pairing_id),
            state: State::Open,
            challenge: hex_lower(&challenge),
            salt: hex_lower(&salt),
            expires_at_ms,
            attempts: 0,
            controller: None,
            outcome: None,
            grants: None,
        })
    }

    /// Stato corrente.
    pub fn state(&self) -> State {
        self.state
    }

    /// Identificativo della cerimonia.
    pub fn pairing_id(&self) -> &str {
        &self.pairing_id
    }

    /// Materiale della challenge da cui derivano i codici.
    pub fn challenge(&self) -> &str {
        &self.challenge
    }

    /// Sale del rafforzamento della password PAKE.
    pub fn salt(&self) -> &str {
        &self.salt
    }

    /// Istante di scadenza in millisecondi dall'epoca Unix.
    pub fn expires_at_ms(&self) -> u64 {
        self.expires_at_ms
    }

    /// Tentativi falliti contati nella finestra.
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    /// Controller proposto, presente da `proposed` in poi.
    pub fn controller(&self) -> Option<&Proposal> {
        self.controller.as_ref()
    }

    /// Esito confermato, presente da `committing` in poi.
    pub fn outcome(&self) -> Option<&Outcome> {
        self.outcome.as_ref()
    }

    /// I grant con cui l'associazione nasce (AD-071), presenti da `committing`
    /// in poi; assente nei record scritti dalle versioni precedenti, che si
    /// riconciliano con l'insieme vuoto.
    pub fn grants(&self) -> Option<&ControllerGrants> {
        self.grants.as_ref()
    }

    /// Vero se la finestra è ancora aperta allo scambio o alla conferma.
    pub fn is_open_or_proposed(&self) -> bool {
        matches!(self.state, State::Open | State::Proposed)
    }

    /// Vero se la finestra è scaduta all'istante indicato. Non cambia lo stato:
    /// la transizione a `expired` avviene in [`Record::expire_if_due`] o nella
    /// prima transizione che valuta la scadenza.
    pub fn is_due(&self, now_ms: u64) -> bool {
        self.is_open_or_proposed() && now_ms >= self.expires_at_ms
    }

    /// Porta il record a `expired` se la finestra è dovuta; restituisce vero se
    /// lo stato è cambiato.
    pub fn expire_if_due(&mut self, now_ms: u64) -> bool {
        if self.is_due(now_ms) {
            self.state = State::Expired;
            return true;
        }
        false
    }

    /// Registra lo scambio riuscito e la descrizione del controller.
    pub fn propose(&mut self, now_ms: u64, proposal: Proposal) -> Result<(), PairingError> {
        if self.expire_if_due(now_ms) {
            return Err(PairingError::Expired);
        }
        match self.state {
            State::Open => {}
            State::Expired => return Err(PairingError::Expired),
            state if state.is_terminal() => return Err(PairingError::AlreadyResolved { state }),
            state => return Err(PairingError::NotOpen { state }),
        }
        proposal.validate()?;
        if proposal.public_key.is_none() {
            return Err(PairingError::Invalid {
                detail: "proposta senza chiave pubblica del controller".to_owned(),
            });
        }
        self.controller = Some(proposal);
        self.state = State::Proposed;
        Ok(())
    }

    /// Conta uno scambio o una conferma fallita. Il quinto tentativo fallito
    /// porta il record a `cancelled`.
    pub fn refuse(&mut self, now_ms: u64) -> Result<(), PairingError> {
        if self.expire_if_due(now_ms) {
            return Err(PairingError::Expired);
        }
        match self.state {
            State::Open | State::Proposed => {}
            State::Expired => return Err(PairingError::Expired),
            state if state.is_terminal() => return Err(PairingError::AlreadyResolved { state }),
            state => return Err(PairingError::NotOpen { state }),
        }
        self.attempts = self.attempts.saturating_add(1);
        if self.attempts >= MAX_ATTEMPTS {
            self.state = State::Cancelled;
            return Err(PairingError::AttemptsExhausted {
                attempts: self.attempts,
            });
        }
        Ok(())
    }

    /// Registra la conferma locale, i grant scelti e l'esito già calcolato,
    /// passando a `committing`. Una scadenza sopraggiunta qui risolve la gara
    /// nel passo della conferma: il record diventa `expired` e l'esito è
    /// `alreadyResolved` (G6).
    pub fn begin_commit(
        &mut self,
        now_ms: u64,
        outcome: Outcome,
        grants: ControllerGrants,
    ) -> Result<(), PairingError> {
        if self.expire_if_due(now_ms) {
            return Err(PairingError::AlreadyResolved {
                state: State::Expired,
            });
        }
        match self.state {
            State::Proposed => {}
            State::Expired => {
                return Err(PairingError::AlreadyResolved {
                    state: State::Expired,
                });
            }
            state if state.is_terminal() => return Err(PairingError::AlreadyResolved { state }),
            state => return Err(PairingError::NotOpen { state }),
        }
        outcome.validate()?;
        self.outcome = Some(outcome);
        self.grants = Some(grants);
        self.state = State::Committing;
        Ok(())
    }

    /// Conclude il commit dopo la scrittura dell'associazione.
    pub fn confirm(&mut self) -> Result<(), PairingError> {
        match self.state {
            State::Committing => {
                self.state = State::Confirmed;
                Ok(())
            }
            State::Expired => Err(PairingError::AlreadyResolved {
                state: State::Expired,
            }),
            state if state.is_terminal() => Err(PairingError::AlreadyResolved { state }),
            state => Err(PairingError::NotOpen { state }),
        }
    }

    /// Porta un record confermato a `closed` dopo la prima consegna persistita
    /// sul canale (D13 P3). Un record già `closed` non cambia; ogni altro
    /// stato è un rifiuto che non tocca il record: la chiusura non inventa
    /// un'associazione.
    pub fn close(&mut self) -> Result<(), PairingError> {
        match self.state {
            State::Confirmed => {
                self.state = State::Closed;
                Ok(())
            }
            State::Closed => Ok(()),
            State::Expired | State::Cancelled | State::Committing => {
                Err(PairingError::AlreadyResolved { state: self.state })
            }
            state => Err(PairingError::NotOpen { state }),
        }
    }

    /// Abbandona un commit che non potrà mai riuscire: il registro rifiuta
    /// la voce per un conflitto permanente (stesso identificativo o stessa
    /// chiave già presenti). Il record passa a `cancelled` senza esito né
    /// grant, così non blocca più l'apertura di una finestra nuova e nessuna
    /// associazione viene inventata.
    pub fn abandon(&mut self) -> Result<(), PairingError> {
        match self.state {
            State::Committing => {
                self.outcome = None;
                self.grants = None;
                self.state = State::Cancelled;
                Ok(())
            }
            state if state.is_terminal() => Err(PairingError::AlreadyResolved { state }),
            state => Err(PairingError::NotOpen { state }),
        }
    }

    /// Annulla una finestra aperta o proposta.
    pub fn cancel(&mut self, now_ms: u64) -> Result<(), PairingError> {
        if self.expire_if_due(now_ms) {
            return Err(PairingError::AlreadyResolved {
                state: State::Expired,
            });
        }
        match self.state {
            State::Open | State::Proposed => {}
            State::Expired => {
                return Err(PairingError::AlreadyResolved {
                    state: State::Expired,
                });
            }
            state if state.is_terminal() => return Err(PairingError::AlreadyResolved { state }),
            state => return Err(PairingError::NotOpen { state }),
        }
        self.state = State::Cancelled;
        Ok(())
    }

    /// Verifica gli invarianti del record e la coerenza fra stato, controller
    /// ed esito.
    pub fn validate(&self) -> Result<(), PairingError> {
        if !is_hex(&self.pairing_id, PAIRING_ID_BYTES) {
            return Err(PairingError::Invalid {
                detail: "pairingId fuori formato".to_owned(),
            });
        }
        if !is_hex(&self.challenge, CHALLENGE_BYTES) {
            return Err(PairingError::Invalid {
                detail: "challenge fuori formato".to_owned(),
            });
        }
        if !is_hex(&self.salt, SALT_BYTES) {
            return Err(PairingError::Invalid {
                detail: "salt fuori formato".to_owned(),
            });
        }
        if self.expires_at_ms == 0 {
            return Err(PairingError::Invalid {
                detail: "expiresAtMs nullo".to_owned(),
            });
        }
        if self.attempts > MAX_ATTEMPTS {
            return Err(PairingError::Invalid {
                detail: format!("attempts oltre il limite di {MAX_ATTEMPTS}"),
            });
        }
        if let Some(controller) = &self.controller {
            controller.validate()?;
        }
        if let Some(outcome) = &self.outcome {
            outcome.validate()?;
        }
        match self.state {
            State::Open => {
                if self.controller.is_some() || self.outcome.is_some() || self.grants.is_some() {
                    return Err(PairingError::Invalid {
                        detail: "open con controller, esito o grant".to_owned(),
                    });
                }
            }
            State::Proposed => {
                if self.controller.is_none() || self.outcome.is_some() || self.grants.is_some() {
                    return Err(PairingError::Invalid {
                        detail: "proposed senza controller o con esito o grant".to_owned(),
                    });
                }
            }
            State::Committing | State::Confirmed | State::Closed => {
                if self.controller.is_none() || self.outcome.is_none() {
                    return Err(PairingError::Invalid {
                        detail: format!("{} senza controller o esito", self.state),
                    });
                }
                // I grant mancano soltanto nei record scritti prima di
                // AD-071: si leggono, e la riconciliazione usa l'insieme vuoto.
            }
            State::Expired | State::Cancelled => {
                if self.outcome.is_some() {
                    return Err(PairingError::Invalid {
                        detail: format!("{} con esito", self.state),
                    });
                }
                if self.grants.is_some() {
                    return Err(PairingError::Invalid {
                        detail: format!("{} con grant", self.state),
                    });
                }
            }
        }
        Ok(())
    }
}

/// Esito del parsing di `pairing.json`.
#[derive(Debug)]
pub(crate) enum Parsed {
    /// Record convalidato.
    Record(Box<Record>),
    /// Versione non compresa.
    UnsupportedSchema { schema_version: u64 },
    /// Documento inutilizzabile.
    Invalid { detail: String },
}

#[derive(Deserialize)]
struct Header {
    #[serde(rename = "schemaVersion")]
    schema_version: u64,
}

/// Schema 3 (AD-071): il record porta i grant da `committing` in poi.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Document {
    #[serde(rename = "schemaVersion")]
    schema_version: u64,
    #[serde(rename = "pairingId")]
    pairing_id: String,
    state: State,
    challenge: String,
    salt: String,
    #[serde(rename = "expiresAtMs")]
    expires_at_ms: u64,
    attempts: u32,
    controller: Option<Proposal>,
    outcome: Option<Outcome>,
    grants: Option<ControllerGrants>,
}

/// Forma esatta dello schema 2 scritta dal passo P2 di D13: il record non ha
/// grant. Un documento v2 con quel campo è un rifiuto, non una migrazione
/// implicita.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DocumentV2 {
    #[serde(rename = "schemaVersion")]
    _schema_version: u64,
    #[serde(rename = "pairingId")]
    pairing_id: String,
    state: State,
    challenge: String,
    salt: String,
    #[serde(rename = "expiresAtMs")]
    expires_at_ms: u64,
    attempts: u32,
    controller: Option<Proposal>,
    outcome: Option<Outcome>,
}

/// Forma esatta dello schema 1 scritto da D12: la proposta non ha chiave e lo
/// stato `closed` non esiste. Un documento v1 con campi della versione
/// successiva è un rifiuto, non una migrazione implicita.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentV1 {
    #[serde(rename = "schemaVersion")]
    _schema_version: u64,
    #[serde(rename = "pairingId")]
    pairing_id: String,
    state: StateV1,
    challenge: String,
    salt: String,
    #[serde(rename = "expiresAtMs")]
    expires_at_ms: u64,
    attempts: u32,
    controller: Option<ProposalV1>,
    outcome: Option<Outcome>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum StateV1 {
    Open,
    Proposed,
    Committing,
    Confirmed,
    Expired,
    Cancelled,
}

impl From<StateV1> for State {
    fn from(state: StateV1) -> Self {
        match state {
            StateV1::Open => State::Open,
            StateV1::Proposed => State::Proposed,
            StateV1::Committing => State::Committing,
            StateV1::Confirmed => State::Confirmed,
            StateV1::Expired => State::Expired,
            StateV1::Cancelled => State::Cancelled,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProposalV1 {
    id: String,
    name: String,
    fingerprint: String,
}

/// Interpreta un documento del record senza toccare il file system.
pub(crate) fn parse(bytes: &[u8]) -> Parsed {
    let header: Header = match serde_json::from_slice(bytes) {
        Ok(header) => header,
        Err(error) => {
            return Parsed::Invalid {
                detail: error.to_string(),
            };
        }
    };
    match header.schema_version {
        STORED_V1_SCHEMA_VERSION => parse_v1(bytes),
        STORED_V2_SCHEMA_VERSION => parse_v2(bytes),
        SCHEMA_VERSION => parse_current(bytes),
        schema_version => Parsed::UnsupportedSchema { schema_version },
    }
}

fn parse_v1(bytes: &[u8]) -> Parsed {
    let document: DocumentV1 = match serde_json::from_slice(bytes) {
        Ok(document) => document,
        Err(error) => {
            return Parsed::Invalid {
                detail: error.to_string(),
            };
        }
    };
    let record = Record {
        pairing_id: document.pairing_id,
        state: document.state.into(),
        challenge: document.challenge,
        salt: document.salt,
        expires_at_ms: document.expires_at_ms,
        attempts: document.attempts,
        controller: document.controller.map(|proposal| Proposal {
            id: proposal.id,
            name: proposal.name,
            fingerprint: proposal.fingerprint,
            public_key: None,
        }),
        outcome: document.outcome,
        grants: None,
    };
    validated(record)
}

fn parse_v2(bytes: &[u8]) -> Parsed {
    let document: DocumentV2 = match serde_json::from_slice(bytes) {
        Ok(document) => document,
        Err(error) => {
            return Parsed::Invalid {
                detail: error.to_string(),
            };
        }
    };
    let record = Record {
        pairing_id: document.pairing_id,
        state: document.state,
        challenge: document.challenge,
        salt: document.salt,
        expires_at_ms: document.expires_at_ms,
        attempts: document.attempts,
        controller: document.controller,
        outcome: document.outcome,
        grants: None,
    };
    validated(record)
}

fn parse_current(bytes: &[u8]) -> Parsed {
    let document: Document = match serde_json::from_slice(bytes) {
        Ok(document) => document,
        Err(error) => {
            return Parsed::Invalid {
                detail: error.to_string(),
            };
        }
    };
    let record = Record {
        pairing_id: document.pairing_id,
        state: document.state,
        challenge: document.challenge,
        salt: document.salt,
        expires_at_ms: document.expires_at_ms,
        attempts: document.attempts,
        controller: document.controller,
        outcome: document.outcome,
        grants: document.grants,
    };
    validated(record)
}

fn validated(record: Record) -> Parsed {
    match record.validate() {
        Ok(()) => Parsed::Record(Box::new(record)),
        Err(error) => Parsed::Invalid {
            detail: error.to_string(),
        },
    }
}

/// Serializza il record nella forma canonica, con un solo a capo finale.
pub(crate) fn serialize(record: &Record) -> Result<Vec<u8>, PairingError> {
    record.validate()?;
    let document = Document {
        schema_version: SCHEMA_VERSION,
        pairing_id: record.pairing_id.clone(),
        state: record.state,
        challenge: record.challenge.clone(),
        salt: record.salt.clone(),
        expires_at_ms: record.expires_at_ms,
        attempts: record.attempts,
        controller: record.controller.clone(),
        outcome: record.outcome.clone(),
        grants: record.grants.clone(),
    };
    serde_json::to_vec(&document)
        .map(|mut bytes| {
            bytes.push(b'\n');
            bytes
        })
        .map_err(|error| PairingError::Serialize {
            detail: error.to_string(),
        })
}

fn is_hex(value: &str, bytes: usize) -> bool {
    value.len() == bytes * 2
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Decodifica un valore già verificato con [`is_hex`].
fn hex_bytes(value: &str) -> Vec<u8> {
    value
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let text = std::str::from_utf8(pair).expect("esadecimale ASCII");
            u8::from_str_radix(text, 16).expect("esadecimale valido")
        })
        .collect()
}

/// Rifiuto della macchina degli stati o del documento.
#[derive(Debug)]
pub enum PairingError {
    /// La transizione richiesta non è ammessa nello stato corrente.
    NotOpen { state: State },
    /// Il pairing è già concluso o annullato.
    AlreadyResolved { state: State },
    /// La finestra è scaduta.
    Expired,
    /// I tentativi della finestra sono esauriti.
    AttemptsExhausted { attempts: u32 },
    /// Il documento o uno dei suoi campi non è valido.
    Invalid { detail: String },
    /// Lo schema non è compreso e non viene migrato.
    UnsupportedSchema { schema_version: u64 },
    /// Il file supera il limite di lettura.
    TooLarge { path: PathBuf, limit: u64 },
    /// Lettura fallita dopo l'apertura verificata.
    Read { path: PathBuf, source: io::Error },
    /// Scrittura del temporaneo fallita.
    Io { path: PathBuf, source: io::Error },
    /// La primitiva di piattaforma ha rifiutato collegamento, tipo,
    /// proprietario o protezioni.
    Protection(PlatformError),
    /// Una scrittura, sincronizzazione o pubblicazione è fallita.
    Write {
        action: &'static str,
        source: PlatformError,
    },
    /// La serializzazione del record è fallita.
    Serialize { detail: String },
    /// I nomi dei file temporanei sono esauriti per collisioni ripetute.
    TemporaryCollision { name: String },
    /// La scadenza calcolata non è rappresentabile.
    ClockOverflow,
    /// La sorgente di entropia ha rifiutato la richiesta.
    Entropy(PlatformError),
}

impl fmt::Display for PairingError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PairingError::NotOpen { state } => {
                write!(formatter, "pairing non aperto: stato {state}")
            }
            PairingError::AlreadyResolved { state } => {
                write!(formatter, "pairing già risolto: stato {state}")
            }
            PairingError::Expired => formatter.write_str("pairing scaduto"),
            PairingError::AttemptsExhausted { attempts } => {
                write!(formatter, "tentativi esauriti: {attempts}")
            }
            PairingError::Invalid { detail } => {
                write!(formatter, "record di pairing non valido: {detail}")
            }
            PairingError::UnsupportedSchema { schema_version } => {
                write!(
                    formatter,
                    "schema del pairing non compreso: {schema_version}"
                )
            }
            PairingError::TooLarge { path, limit } => write!(
                formatter,
                "{} supera il limite di {limit} byte",
                path.display()
            ),
            PairingError::Read { path, source } => {
                write!(formatter, "lettura di {} fallita: {source}", path.display())
            }
            PairingError::Io { path, source } => {
                write!(
                    formatter,
                    "scrittura di {} fallita: {source}",
                    path.display()
                )
            }
            PairingError::Protection(error) => {
                write!(formatter, "protezione della radice rifiutata: {error}")
            }
            PairingError::Write { action, source } => {
                write!(formatter, "{action} fallita: {source}")
            }
            PairingError::Serialize { detail } => {
                write!(formatter, "serializzazione del pairing fallita: {detail}")
            }
            PairingError::TemporaryCollision { name } => {
                write!(formatter, "temporanei esauriti per {name}")
            }
            PairingError::ClockOverflow => {
                formatter.write_str("scadenza del pairing non rappresentabile")
            }
            PairingError::Entropy(error) => {
                write!(formatter, "sorgente di entropia non disponibile: {error}")
            }
        }
    }
}

impl Error for PairingError {}

impl From<PlatformError> for PairingError {
    fn from(error: PlatformError) -> Self {
        PairingError::Protection(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(now_ms: u64) -> Record {
        Record::start_with(
            now_ms,
            [0x11; PAIRING_ID_BYTES],
            [0x22; CHALLENGE_BYTES],
            [0x33; SALT_BYTES],
        )
        .expect("record di prova")
    }

    fn proposal_key() -> String {
        let mut key = [0x11u8; PUBLIC_KEY_BYTES];
        key[0] = 0x02;
        hex_lower(&key)
    }

    fn fingerprint(public_key: &str) -> String {
        hex_lower(&Sha256::digest(hex_bytes(public_key))[..FINGERPRINT_BYTES])
    }

    fn proposal() -> Proposal {
        let public_key = proposal_key();
        Proposal {
            id: "aa".repeat(PAIRING_ID_BYTES),
            name: "Telefono".to_owned(),
            fingerprint: fingerprint(&public_key),
            public_key: Some(public_key),
        }
    }

    fn outcome() -> Outcome {
        Outcome {
            nonce: "cc".repeat(OUTCOME_NONCE_BYTES),
            mac: "dd".repeat(OUTCOME_MAC_BYTES),
        }
    }

    #[test]
    fn start_is_open_and_canonical() {
        let record = started(1_000);
        assert_eq!(record.state(), State::Open);
        assert_eq!(record.pairing_id(), "11".repeat(PAIRING_ID_BYTES));
        assert_eq!(record.challenge(), "22".repeat(CHALLENGE_BYTES));
        assert_eq!(record.salt(), "33".repeat(SALT_BYTES));
        assert_eq!(record.expires_at_ms(), 1_000 + TTL_MS);
        assert_eq!(record.attempts(), 0);
        assert!(record.controller().is_none());
        assert!(record.outcome().is_none());
        record.validate().expect("record valido");
    }

    #[test]
    fn start_draws_distinct_material() {
        let first = Record::start(0).expect("prima apertura");
        let second = Record::start(0).expect("seconda apertura");
        assert_ne!(first.pairing_id(), second.pairing_id());
        assert_ne!(first.challenge(), second.challenge());
    }

    #[test]
    fn start_refuses_an_unrepresentable_expiry() {
        let error = Record::start_with(
            u64::MAX - TTL_MS + 1,
            [0u8; PAIRING_ID_BYTES],
            [0u8; CHALLENGE_BYTES],
            [0u8; SALT_BYTES],
        )
        .unwrap_err();
        assert!(matches!(error, PairingError::ClockOverflow));
    }

    #[test]
    fn happy_path_reaches_confirmed() {
        let mut record = started(1_000);
        record.propose(1_100, proposal()).expect("proposta");
        assert_eq!(record.state(), State::Proposed);
        record
            .begin_commit(1_200, outcome(), ControllerGrants::none())
            .expect("commit");
        assert_eq!(record.state(), State::Committing);
        record.confirm().expect("conferma");
        assert_eq!(record.state(), State::Confirmed);
        assert!(record.state().is_terminal());
        record.validate().expect("record confermato valido");
    }

    #[test]
    fn propose_requires_an_open_window() {
        let mut record = started(1_000);
        record.propose(1_100, proposal()).expect("proposta");
        let error = record.propose(1_200, proposal()).unwrap_err();
        assert!(matches!(
            error,
            PairingError::NotOpen {
                state: State::Proposed
            }
        ));
        record.cancel(1_300).expect("annullamento");
        let error = record.propose(1_400, proposal()).unwrap_err();
        assert!(matches!(
            error,
            PairingError::AlreadyResolved {
                state: State::Cancelled
            }
        ));
    }

    #[test]
    fn expiry_is_evaluated_before_the_transition() {
        let mut record = started(0);
        record.propose(TTL_MS - 1, proposal()).expect("proposta");
        let error = record
            .begin_commit(TTL_MS, outcome(), ControllerGrants::none())
            .unwrap_err();
        assert!(matches!(
            error,
            PairingError::AlreadyResolved {
                state: State::Expired
            }
        ));
        assert_eq!(record.state(), State::Expired);
        assert!(!record.expire_if_due(TTL_MS + 1));
        let error = record.propose(TTL_MS + 2, proposal()).unwrap_err();
        assert!(matches!(error, PairingError::Expired));
    }

    #[test]
    fn confirmed_does_not_expire_with_time() {
        let mut record = started(0);
        record.propose(1, proposal()).expect("proposta");
        record
            .begin_commit(2, outcome(), ControllerGrants::none())
            .expect("commit");
        record.confirm().expect("conferma");
        assert!(!record.expire_if_due(u64::MAX));
        assert_eq!(record.state(), State::Confirmed);
    }

    #[test]
    fn refusals_are_counted_and_cancel_the_window() {
        let mut record = started(0);
        for attempt in 1..MAX_ATTEMPTS {
            record.refuse(1).expect("tentativo contato");
            assert_eq!(record.attempts(), attempt);
            assert_eq!(record.state(), State::Open);
        }
        let error = record.refuse(1).unwrap_err();
        assert!(matches!(
            error,
            PairingError::AttemptsExhausted { attempts } if attempts == MAX_ATTEMPTS
        ));
        assert_eq!(record.state(), State::Cancelled);
        let error = record.refuse(1).unwrap_err();
        assert!(matches!(
            error,
            PairingError::AlreadyResolved {
                state: State::Cancelled
            }
        ));
    }

    #[test]
    fn confirm_requires_committing() {
        let mut record = started(0);
        let error = record.confirm().unwrap_err();
        assert!(matches!(
            error,
            PairingError::NotOpen { state: State::Open }
        ));
        record.propose(1, proposal()).expect("proposta");
        let error = record.confirm().unwrap_err();
        assert!(matches!(
            error,
            PairingError::NotOpen {
                state: State::Proposed
            }
        ));
    }

    #[test]
    fn a_confirmed_record_cannot_be_cancelled() {
        let mut record = started(0);
        record.propose(1, proposal()).expect("proposta");
        record
            .begin_commit(2, outcome(), ControllerGrants::none())
            .expect("commit");
        record.confirm().expect("conferma");
        let error = record.cancel(3).unwrap_err();
        assert!(matches!(
            error,
            PairingError::AlreadyResolved {
                state: State::Confirmed
            }
        ));
    }

    #[test]
    fn document_round_trips() {
        let mut record = started(1_000);
        record.propose(1_001, proposal()).expect("proposta");
        record
            .begin_commit(1_002, outcome(), ControllerGrants::none())
            .expect("commit");
        record.confirm().expect("conferma");
        let bytes = serialize(&record).expect("serializzazione");
        assert!(bytes.ends_with(b"\n"));
        match parse(&bytes) {
            Parsed::Record(parsed) => assert_eq!(*parsed, record),
            other => panic!("record atteso, trovato {other:?}"),
        }
    }

    #[test]
    fn parse_refuses_a_future_schema() {
        let bytes = br#"{"schemaVersion":4,"pairingId":"11","state":"open","challenge":"22","salt":"33","expiresAtMs":1,"attempts":0,"controller":null,"outcome":null,"grants":null}"#;
        assert!(matches!(
            parse(bytes),
            Parsed::UnsupportedSchema { schema_version: 4 }
        ));
    }

    #[test]
    fn a_v1_record_is_read_without_a_key_and_written_in_the_current_schema() {
        let v1 = br#"{"schemaVersion":1,"pairingId":"11111111111111111111111111111111","state":"proposed","challenge":"2222222222222222222222222222222222222222222222222222222222222222","salt":"33333333333333333333333333333333","expiresAtMs":121000,"attempts":0,"controller":{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","name":"Telefono","fingerprint":"bbbbbbbbbbbbbbbb"},"outcome":null}"#;
        let Parsed::Record(record) = parse(v1) else {
            panic!("record v1 non riconosciuto");
        };
        let controller = record.controller().expect("controller");
        assert!(controller.public_key.is_none());
        assert_eq!(record.state(), State::Proposed);
        let bytes = serialize(&record).expect("serializzazione");
        let document = String::from_utf8(bytes).expect("UTF-8");
        assert!(document.contains("\"schemaVersion\":3"), "{document}");
        assert!(document.contains("\"state\":\"proposed\""), "{document}");
        assert!(!document.contains("publicKey"), "{document}");
        assert!(document.contains("\"grants\":null"), "{document}");
    }

    #[test]
    fn a_v1_document_cannot_smuggle_schema_two_fields() {
        let v1 = br#"{"schemaVersion":1,"pairingId":"11111111111111111111111111111111","state":"proposed","challenge":"2222222222222222222222222222222222222222222222222222222222222222","salt":"33333333333333333333333333333333","expiresAtMs":121000,"attempts":0,"controller":{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","name":"Telefono","fingerprint":"bbbbbbbbbbbbbbbb","publicKey":"02"},"outcome":null}"#;
        assert!(matches!(parse(v1), Parsed::Invalid { .. }));
        let closed = br#"{"schemaVersion":1,"pairingId":"11111111111111111111111111111111","state":"closed","challenge":"2222222222222222222222222222222222222222222222222222222222222222","salt":"33333333333333333333333333333333","expiresAtMs":121000,"attempts":0,"controller":null,"outcome":null}"#;
        assert!(matches!(parse(closed), Parsed::Invalid { .. }));
    }

    #[test]
    fn a_new_proposal_requires_a_coherent_public_key() {
        let mut keyless = proposal();
        keyless.public_key = None;
        let mut record = started(1_000);
        let error = record.propose(1_100, keyless).unwrap_err();
        assert!(matches!(error, PairingError::Invalid { .. }));
        assert_eq!(record.state(), State::Open);

        let mut wrong = proposal();
        wrong.fingerprint = "bb".repeat(FINGERPRINT_BYTES);
        let error = record.propose(1_100, wrong).unwrap_err();
        assert!(matches!(error, PairingError::Invalid { .. }));

        let mut malformed = proposal();
        malformed.public_key = Some(format!("04{}", "11".repeat(PUBLIC_KEY_BYTES - 1)));
        let error = record.propose(1_100, malformed).unwrap_err();
        assert!(matches!(error, PairingError::Invalid { .. }));
    }

    #[test]
    fn close_requires_confirmation_and_is_idempotent() {
        let mut record = started(1_000);
        record.propose(1_001, proposal()).expect("proposta");
        record
            .begin_commit(1_002, outcome(), ControllerGrants::none())
            .expect("commit");
        record.confirm().expect("conferma");
        record.close().expect("chiusura");
        assert_eq!(record.state(), State::Closed);
        record.validate().expect("record chiuso valido");
        record.close().expect("seconda chiusura senza effetti");
        assert_eq!(record.state(), State::Closed);
        let Parsed::Record(parsed) = parse(&serialize(&record).expect("serializzazione")) else {
            panic!("record chiuso non riletto");
        };
        assert_eq!(*parsed, record);
    }

    #[test]
    fn close_refuses_records_that_are_not_confirmed() {
        let mut open = started(1_000);
        assert!(matches!(
            open.close(),
            Err(PairingError::NotOpen { state: State::Open })
        ));

        let mut committing = started(1_000);
        committing.propose(1_001, proposal()).expect("proposta");
        committing
            .begin_commit(1_002, outcome(), ControllerGrants::none())
            .expect("commit");
        assert!(matches!(
            committing.close(),
            Err(PairingError::AlreadyResolved {
                state: State::Committing
            })
        ));

        let mut expired = started(1_000);
        expired.expire_if_due(1_000 + TTL_MS);
        assert!(matches!(
            expired.close(),
            Err(PairingError::AlreadyResolved {
                state: State::Expired
            })
        ));
    }

    #[test]
    fn closed_is_terminal_and_round_trips() {
        let mut record = started(1_000);
        record.propose(1_001, proposal()).expect("proposta");
        record
            .begin_commit(1_002, outcome(), ControllerGrants::none())
            .expect("commit");
        record.confirm().expect("conferma");
        let document = String::from_utf8(serialize(&record).expect("serializzazione"))
            .expect("UTF-8")
            .replace("\"state\":\"confirmed\"", "\"state\":\"closed\"");
        let Parsed::Record(closed) = parse(document.as_bytes()) else {
            panic!("record chiuso non riconosciuto");
        };
        assert_eq!(closed.state(), State::Closed);
        assert!(closed.state().is_terminal());
        closed.validate().expect("record chiuso valido");
        let mut closed = closed;
        assert!(matches!(
            closed.cancel(2_000),
            Err(PairingError::AlreadyResolved {
                state: State::Closed
            })
        ));
        let bytes = serialize(&closed).expect("serializzazione");
        let Parsed::Record(parsed) = parse(&bytes) else {
            panic!("record chiuso non riletto");
        };
        assert_eq!(parsed, closed);
    }

    /// AD-071: il record conserva i grant scelti da `committing` in poi, nello
    /// schema 3; un documento più vecchio non può portarli e si legge senza.
    #[test]
    fn the_record_keeps_the_grants_of_the_commit_in_schema_three() {
        let grants = ControllerGrants::with_destinations(totum_contract::RiskClass::High, []);
        let mut record = started(1_000);
        record.propose(1_001, proposal()).expect("proposta");
        record
            .begin_commit(1_002, outcome(), grants.clone())
            .expect("commit");
        assert_eq!(record.grants(), Some(&grants));
        record.confirm().expect("conferma");
        let bytes = serialize(&record).expect("serializzazione");
        let document = String::from_utf8(bytes.clone()).expect("UTF-8");
        assert!(document.contains("\"schemaVersion\":3"), "{document}");
        assert!(
            document.contains("\"grants\":{\"maxClass\":\"high\""),
            "{document}"
        );
        let Parsed::Record(parsed) = parse(&bytes) else {
            panic!("record non riletto");
        };
        assert_eq!(*parsed, record);

        // Abbandonare il commit toglie anche i grant.
        let mut abandoned = started(1_000);
        abandoned.propose(1_001, proposal()).expect("proposta");
        abandoned
            .begin_commit(1_002, outcome(), grants.clone())
            .expect("commit");
        abandoned.abandon().expect("abbandono");
        assert!(abandoned.grants().is_none());
        abandoned.validate().expect("record annullato");

        // Un documento di schema 2 si legge senza grant.
        let v2 = br#"{"schemaVersion":2,"pairingId":"11111111111111111111111111111111","state":"committing","challenge":"2222222222222222222222222222222222222222222222222222222222222222","salt":"33333333333333333333333333333333","expiresAtMs":121000,"attempts":0,"controller":{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","name":"Telefono","fingerprint":"bbbbbbbbbbbbbbbb"},"outcome":{"nonce":"cccccccccccccccccccccccccccccccc","mac":"dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"}}"#;
        let Parsed::Record(mut legacy) = parse(v2) else {
            panic!("record v2 non riconosciuto");
        };
        assert!(legacy.grants().is_none());
        let rewritten =
            String::from_utf8(serialize(&legacy).expect("serializzazione")).expect("UTF-8");
        assert!(rewritten.contains("\"schemaVersion\":3"), "{rewritten}");
        assert!(rewritten.contains("\"grants\":null"), "{rewritten}");
        let _ = &mut legacy;
        // E non può portarli.
        let smuggled = String::from_utf8(v2.to_vec()).expect("UTF-8").replace(
            "\"attempts\":0,",
            "\"attempts\":0,\"grants\":{\"maxClass\":\"high\",\"destinations\":[],\"kinds\":[]},",
        );
        assert!(matches!(parse(smuggled.as_bytes()), Parsed::Invalid { .. }));
        // Uno stato senza commit non li ammette.
        let open = String::from_utf8(serialize(&started(1_000)).expect("serializzazione"))
            .expect("UTF-8")
            .replace(
                "\"grants\":null",
                "\"grants\":{\"maxClass\":\"high\",\"destinations\":[],\"kinds\":[]}",
            );
        assert!(matches!(parse(open.as_bytes()), Parsed::Invalid { .. }));
    }

    #[test]
    fn parse_refuses_incoherent_documents() {
        let valid =
            String::from_utf8(serialize(&started(1_000)).expect("serializzazione")).expect("UTF-8");
        let uppercase = valid.replace("\"11", "\"1A");
        assert!(matches!(
            parse(uppercase.as_bytes()),
            Parsed::Invalid { .. }
        ));

        let unknown = valid.replacen("\"attempts\":0", "\"attempts\":0,\"extra\":true", 1);
        assert!(matches!(parse(unknown.as_bytes()), Parsed::Invalid { .. }));

        let confirmed_without_outcome =
            valid.replace("\"state\":\"open\"", "\"state\":\"confirmed\"");
        assert!(matches!(
            parse(confirmed_without_outcome.as_bytes()),
            Parsed::Invalid { .. }
        ));

        let too_many = valid.replace("\"attempts\":0", "\"attempts\":6");
        assert!(matches!(parse(too_many.as_bytes()), Parsed::Invalid { .. }));
    }
}
