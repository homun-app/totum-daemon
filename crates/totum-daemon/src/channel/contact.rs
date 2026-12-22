//! Prima consegna sul canale del controller (D13 P3).
//!
//! Quando una connessione autenticata appartiene a una voce attiva senza
//! `firstContact`, l'hub crea la credenziale del relay se manca, la persiste
//! nel registro **prima** di qualunque invio e consegna un documento `welcome`
//! con la revisione dei grant, i grant correnti, la credenziale e il
//! flag `firstDelivery`. Il client risponde `welcomeAck`; soltanto dopo la
//! persistenza di `firstContact` l'hub chiude il record di pairing quando è
//! ancora quello del controller e risponde `ackOk`. Da N2 (AD-059) i grant
//! portano `actions` soltanto quando l'insieme non è vuoto.
//!
//! Ordine e idempotenza:
//!
//! - la credenziale non lascia l'hub prima di essere durabile: [`prepare`]
//!   restituisce un valore soltanto dopo la scrittura, e un arresto prima
//!   della persistenza non invia nulla; il tentativo successivo genera un
//!   valore nuovo (G2);
//! - un arresto dopo la persistenza e prima dell'invio lascia la credenziale
//!   nel registro: la riconnessione consegna lo stesso valore (G3);
//! - un arresto dopo l'invio e prima del riscontro ripete la stessa consegna,
//!   con `firstDelivery: true` finché `firstContact` è assente (G4);
//! - dopo il riscontro `welcome` porta i grant correnti, `firstDelivery:
//!   false` e la stessa credenziale; un `welcomeAck` ripetuto è accolto di
//!   nuovo e non riscrive né `firstContact` né il record di pairing;
//! - due prime connessioni simultanee condividono una sola credenziale: la
//!   preparazione è serializzata nel processo, e il registro conserva la
//!   prima scrittura.
//!
//! Revoca: se la voce è revocata fra handshake e consegna, o fra `welcome` e
//! `welcomeAck`, l'hub risponde soltanto `appError revoked` e non consegna né
//! persiste nulla. Lo stesso vale per un riscontro ripetuto dopo la revoca.
//!
//! Attivazione (AD-070): una voce `pending` — nata dal pairing, in attesa del
//! telefono — è riconosciuta come una attiva, perché questo contatto
//! autenticato con la sua chiave è la prova di possesso che la attiva: il
//! riscontro `welcomeAck` la porta ad `active` nello stesso passo che scrive
//! `firstContact`. Una `pending` la cui scadenza è passata riceve `appError
//! revoked`, come una revocata, finché la pulizia del residente non la revoca.
//!
//! I documenti di questo modulo (`welcome`, `welcomeAck`, `ackOk`) sono del
//! canale e non della superficie B: schema 1, campo `type`, framing condiviso a
//! quattro byte big-endian, limite di 64 KiB. Come `appError`, non appartengono
//! al contratto della superficie B.
//!
//! Silenzio e redazione: una chiave sconosciuta chiude in silenzio, nessun
//! documento porta chiavi, impronte o percorsi, e la credenziale non compare
//! nel record di pairing, nel journal, nei log redatti né nella forma `Debug`
//! di [`Prepared`].

use std::fmt;
use std::io;

use serde::{Deserialize, Serialize};

use super::access;
use super::cert::COMPRESSED_KEY_BYTES;
use super::server::Session;
use crate::administration::{AdminError, Administration};
use crate::controller_registry::{ControllerGrants, RegistryError, hex_lower};
use crate::pairing::{self, PairingError, State, save as save_pairing};
use crate::platform::SharedRoot;
use totum_contract::frame::{FrameError, read_frame, write_frame};

/// Versione dello schema dei documenti del primo collegamento.
pub const CONTACT_SCHEMA_VERSION: u64 = 1;
/// Tipo del documento di consegna.
pub const WELCOME_TYPE: &str = "welcome";
/// Tipo del riscontro del controller.
pub const WELCOME_ACK_TYPE: &str = "welcomeAck";
/// Tipo dell'esito positivo del primo contatto.
pub const ACK_OK_TYPE: &str = "ackOk";

/// La preparazione e il riscontro scrivono il registro: si serializzano con
/// le altre scritture del processo (D14).
fn lock_delivery() -> std::sync::MutexGuard<'static, ()> {
    crate::administration::exclusive()
}

/// Consegna preparata: la credenziale restituita esiste già nel registro.
///
/// La forma `Debug` redige la credenziale: il valore è un segreto del
/// controller e non deve finire nei log per effetto di una stampa di stato.
#[derive(Clone, Eq, PartialEq)]
pub struct Prepared {
    controller: String,
    public_key: String,
    grant_revision: u64,
    grants: ControllerGrants,
    relay_credential: String,
    first_delivery: bool,
}

impl Prepared {
    /// Identificativo della voce del registro.
    pub fn controller(&self) -> &str {
        &self.controller
    }

    /// Chiave pubblica compressa della voce, 66 esadecimali minuscoli.
    pub fn public_key(&self) -> &str {
        &self.public_key
    }

    /// Revisione complessiva dei grant.
    pub fn grant_revision(&self) -> u64 {
        self.grant_revision
    }

    /// Grant correnti della voce.
    pub fn grants(&self) -> &ControllerGrants {
        &self.grants
    }

    /// Credenziale del relay da consegnare.
    pub fn relay_credential(&self) -> &str {
        &self.relay_credential
    }

    /// Vero quando `firstContact` era assente al momento della preparazione.
    pub fn first_delivery(&self) -> bool {
        self.first_delivery
    }
}

impl fmt::Debug for Prepared {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Prepared")
            .field("controller", &self.controller)
            .field("grant_revision", &self.grant_revision)
            .field("first_delivery", &self.first_delivery)
            .field("relay_credential", &"<redatta>")
            .finish()
    }
}

/// Esito del riconoscimento prima della consegna.
#[derive(Debug)]
pub enum Lookup {
    /// Voce attiva: la consegna è pronta e la credenziale è durabile.
    Ready(Prepared),
    /// Voce revocata: `appError revoked` e chiusura.
    Revoked {
        /// Identificativo della voce.
        controller: String,
    },
    /// Chiave sconosciuta o assente: silenzio.
    Unknown,
}

/// Esito dell'accettazione del riscontro.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Acceptance {
    /// Primo contatto registrato e record di pairing valutato.
    Recorded {
        /// Vero quando questa chiamata ha scritto `firstContact`.
        first_contact: bool,
        /// Vero quando questa chiamata ha attivato una voce `pending`
        /// (AD-070): il telefono si è presentato per la prima volta.
        activated: bool,
        /// Vero quando questa chiamata ha portato il record a `closed`.
        pairing_closed: bool,
    },
    /// Voce revocata fra la consegna e il riscontro: `appError revoked`.
    Revoked,
}

/// Esito completo della prima consegna.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    /// Consegna completata e riscontro inviato.
    Delivered {
        /// Vero quando `welcome` è stato inviato con `firstDelivery: true`.
        first_delivery: bool,
        /// Vero quando questo contatto ha attivato una voce `pending`
        /// (AD-070).
        activated: bool,
    },
    /// Rifiuto `revoked` inviato e sessione da chiudere.
    Refused,
    /// Chiave sconosciuta: nessun byte scritto, sessione da chiudere.
    Silent,
}

/// Errore della prima consegna.
#[derive(Debug)]
pub enum ContactError {
    /// Errore dell'amministrazione o del registro.
    Administration(AdminError),
    /// Errore del record di pairing.
    Pairing(PairingError),
    /// Cornice non valida o troncata.
    Frame(FrameError),
    /// Errore di I/O del flusso.
    Io(io::Error),
    /// Il riscontro non è un `welcomeAck` schema 1.
    InvalidAck {
        /// Dettaglio del controllo fallito.
        detail: String,
    },
}

impl fmt::Display for ContactError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ContactError::Administration(error) => write!(formatter, "{error}"),
            ContactError::Pairing(error) => write!(formatter, "{error}"),
            ContactError::Frame(error) => write!(formatter, "{error}"),
            ContactError::Io(error) => write!(formatter, "{error}"),
            ContactError::InvalidAck { detail } => {
                write!(formatter, "riscontro non valido: {detail}")
            }
        }
    }
}

impl std::error::Error for ContactError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ContactError::Administration(error) => Some(error),
            ContactError::Pairing(error) => Some(error),
            ContactError::Frame(error) => Some(error),
            ContactError::Io(error) => Some(error),
            ContactError::InvalidAck { .. } => None,
        }
    }
}

impl From<AdminError> for ContactError {
    fn from(error: AdminError) -> Self {
        ContactError::Administration(error)
    }
}

impl From<PairingError> for ContactError {
    fn from(error: PairingError) -> Self {
        ContactError::Pairing(error)
    }
}

impl From<FrameError> for ContactError {
    fn from(error: FrameError) -> Self {
        ContactError::Frame(error)
    }
}

impl From<io::Error> for ContactError {
    fn from(error: io::Error) -> Self {
        ContactError::Io(error)
    }
}

/// Prepara la consegna per la chiave presentata dal controller.
///
/// Genera e persiste la credenziale se manca; nessun valore è restituito
/// prima che la scrittura sia avvenuta. La preparazione è serializzata nel
/// processo, così due prime connessioni simultanee condividono la stessa
/// credenziale.
pub fn prepare(
    shared: &SharedRoot,
    spki: Option<[u8; COMPRESSED_KEY_BYTES]>,
    now_ms: u64,
) -> Result<Lookup, ContactError> {
    let Some(spki) = spki else {
        return Ok(Lookup::Unknown);
    };
    let public_key = hex_lower(&spki);
    let _guard = lock_delivery();
    let administration = Administration::open(shared)?;
    let registry = administration.registry()?;
    let Some(controller) = registry.by_public_key(&public_key) else {
        return Ok(Lookup::Unknown);
    };
    let id = controller.id.clone();
    // Una voce in attesa del primo contatto si attiva qui (AD-070); una in
    // attesa scaduta vale come revocata finché la pulizia non la revoca.
    if !controller.accepts_contact(now_ms) {
        return Ok(Lookup::Revoked { controller: id });
    }
    match administration.prepare_delivery(&id, now_ms) {
        Ok(delivery) => Ok(Lookup::Ready(Prepared {
            controller: id,
            public_key,
            grant_revision: delivery.grant_revision,
            grants: delivery.grants,
            relay_credential: delivery.credential,
            first_delivery: delivery.first_delivery,
        })),
        Err(AdminError::Registry(RegistryError::Revoked { .. })) => {
            Ok(Lookup::Revoked { controller: id })
        }
        Err(AdminError::Registry(RegistryError::Unknown { .. })) => Ok(Lookup::Unknown),
        Err(error) => Err(error.into()),
    }
}

/// Accetta il riscontro: registra il primo contatto e chiude il record di
/// pairing quando è ancora quello del controller.
///
/// `firstContact` è scritto una sola volta e prima della chiusura del record;
/// un arresto fra le due scritture lascia il record `confirmed`, che un
/// riscontro successivo chiude senza riscrivere l'istante. Un record assente,
/// di un altro controller o non confermato resta intatto.
pub fn accept(
    shared: &SharedRoot,
    prepared: &Prepared,
    now_ms: u64,
) -> Result<Acceptance, ContactError> {
    let _guard = lock_delivery();
    let administration = Administration::open(shared)?;
    let recorded = match administration.record_first_contact(&prepared.controller, now_ms) {
        Ok(recorded) => recorded,
        Err(AdminError::Registry(RegistryError::Revoked { .. })) => {
            return Ok(Acceptance::Revoked);
        }
        Err(error) => return Err(error.into()),
    };
    let pairing_closed = close_pairing(shared, prepared)?;
    Ok(Acceptance::Recorded {
        first_contact: recorded.newly,
        activated: recorded.activated,
        pairing_closed,
    })
}

fn close_pairing(shared: &SharedRoot, prepared: &Prepared) -> Result<bool, ContactError> {
    let record = match pairing::load(shared.verified_root()) {
        Ok(record) => record,
        // Un documento invalido o di schema non compreso non dimostra che il
        // record sia del controller: resta intatto e la consegna prosegue.
        // Un errore di lettura o di protezione resta operativo e interrompe.
        Err(PairingError::Invalid { .. } | PairingError::UnsupportedSchema { .. }) => {
            return Ok(false);
        }
        Err(error) => return Err(error.into()),
    };
    let Some(mut record) = record else {
        return Ok(false);
    };
    let matches = record.controller().is_some_and(|controller| {
        controller.id == prepared.controller
            && controller.public_key.as_deref() == Some(prepared.public_key.as_str())
    });
    if !matches || record.state() != State::Confirmed {
        return Ok(false);
    }
    record.close()?;
    save_pairing(shared.verified_root(), &record)?;
    Ok(true)
}

#[derive(Serialize)]
struct WelcomeDocument<'a> {
    #[serde(rename = "schemaVersion")]
    schema_version: u64,
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(rename = "grantRevision")]
    grant_revision: u64,
    grants: &'a ControllerGrants,
    #[serde(rename = "relayCredential")]
    relay_credential: &'a str,
    #[serde(rename = "firstDelivery")]
    first_delivery: bool,
}

/// Documento `welcome` senza cornice.
pub fn welcome_document(prepared: &Prepared) -> Vec<u8> {
    serde_json::to_vec(&WelcomeDocument {
        schema_version: CONTACT_SCHEMA_VERSION,
        kind: WELCOME_TYPE,
        grant_revision: prepared.grant_revision,
        grants: &prepared.grants,
        relay_credential: &prepared.relay_credential,
        first_delivery: prepared.first_delivery,
    })
    .expect("il documento di consegna è serializzabile")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WelcomeAck {
    #[serde(rename = "schemaVersion")]
    schema_version: u64,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Serialize)]
struct SimpleDocument<'a> {
    #[serde(rename = "schemaVersion")]
    schema_version: u64,
    #[serde(rename = "type")]
    kind: &'a str,
}

/// Documento `ackOk` senza cornice.
pub fn ack_ok_document() -> Vec<u8> {
    serde_json::to_vec(&SimpleDocument {
        schema_version: CONTACT_SCHEMA_VERSION,
        kind: ACK_OK_TYPE,
    })
    .expect("l'esito positivo è serializzabile")
}

/// Invia `welcome` in un frame e svuota il flusso.
pub fn send_welcome(writer: &mut impl io::Write, prepared: &Prepared) -> Result<(), ContactError> {
    write_frame(writer, &welcome_document(prepared))?;
    Ok(())
}

/// Legge un frame dal flusso e lo interpreta come `welcomeAck` schema 1.
pub fn read_welcome_ack(reader: &mut impl io::Read) -> Result<(), ContactError> {
    let document = read_frame(reader)?;
    let ack: WelcomeAck =
        serde_json::from_slice(&document).map_err(|error| ContactError::InvalidAck {
            detail: error.to_string(),
        })?;
    if ack.schema_version != CONTACT_SCHEMA_VERSION {
        return Err(ContactError::InvalidAck {
            detail: format!("schema {} non compreso", ack.schema_version),
        });
    }
    if ack.kind != WELCOME_ACK_TYPE {
        return Err(ContactError::InvalidAck {
            detail: format!("tipo {:?} atteso {WELCOME_ACK_TYPE}", ack.kind),
        });
    }
    Ok(())
}

/// Invia `ackOk` in un frame e svuota il flusso.
pub fn send_ack_ok(writer: &mut impl io::Write) -> Result<(), ContactError> {
    write_frame(writer, &ack_ok_document())?;
    Ok(())
}

/// Esegue la prima consegna su una sessione autenticata.
///
/// `Silent` e `Refused` significano che la sessione va chiusa: nel secondo
/// caso l'unico byte applicativo scritto è `appError revoked`, nel primo
/// nessuno.
pub fn run(
    shared: &SharedRoot,
    session: &mut Session,
    now_ms: u64,
) -> Result<Outcome, ContactError> {
    let prepared = match prepare(shared, session.peer_spki(), now_ms)? {
        Lookup::Ready(prepared) => prepared,
        Lookup::Revoked { .. } => {
            access::refuse(session, access::REVOKED_CODE)?;
            return Ok(Outcome::Refused);
        }
        Lookup::Unknown => return Ok(Outcome::Silent),
    };
    let first_delivery = prepared.first_delivery;
    send_welcome(session, &prepared)?;
    read_welcome_ack(session)?;
    match accept(shared, &prepared, now_ms)? {
        Acceptance::Revoked => {
            access::refuse(session, access::REVOKED_CODE)?;
            Ok(Outcome::Refused)
        }
        Acceptance::Recorded { activated, .. } => {
            send_ack_ok(session)?;
            Ok(Outcome::Delivered {
                first_delivery,
                activated,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::streaming::Destination;
    use totum_contract::RiskClass;
    use totum_contract::surface_b::ControllerAction;

    fn prepared() -> Prepared {
        Prepared {
            controller: "controller-1".to_owned(),
            public_key: "02".to_owned() + &"11".repeat(32),
            grant_revision: 4,
            grants: ControllerGrants::with_destinations(RiskClass::Medium, [Destination::hub()]),
            relay_credential: "ab".repeat(32),
            first_delivery: true,
        }
    }

    #[test]
    fn the_welcome_document_is_canonical() {
        let document = welcome_document(&prepared());
        let text = String::from_utf8(document.clone()).expect("UTF-8");
        assert_eq!(
            text,
            format!(
                "{{\"schemaVersion\":1,\"type\":\"welcome\",\"grantRevision\":4,\"grants\":{{\"maxClass\":\"medium\",\"destinations\":[{{\"kind\":\"hub\"}}],\"kinds\":[\"approval\",\"input\"]}},\"relayCredential\":\"{}\",\"firstDelivery\":true}}",
                "ab".repeat(32)
            )
        );
        let value: serde_json::Value = serde_json::from_slice(&document).expect("JSON");
        assert_eq!(value["grants"]["maxClass"], "medium");
        let kinds = value["grants"]["kinds"].as_array().expect("tipi");
        assert_eq!(kinds.len(), 2);
        assert!(kinds.contains(&serde_json::json!("approval")));
        assert!(kinds.contains(&serde_json::json!("input")));
    }

    #[test]
    fn the_ack_ok_document_is_canonical() {
        assert_eq!(
            ack_ok_document().as_slice(),
            br#"{"schemaVersion":1,"type":"ackOk"}"#
        );
    }

    /// N2 (AD-059): `welcome` porta `actions` soltanto per un controller che
    /// ha ricevuto un'azione; senza, i byte sono quelli di D13 P3.
    #[test]
    fn welcome_carries_actions_only_when_granted() {
        let mut plain = prepared();
        let without = String::from_utf8(welcome_document(&plain)).expect("UTF-8");
        assert!(!without.contains("\"actions\""), "{without}");

        plain.grants.actions.insert(ControllerAction::StartSession);
        let with = String::from_utf8(welcome_document(&plain)).expect("UTF-8");
        assert!(
            with.contains("\"kinds\":[\"approval\",\"input\"],\"actions\":[\"startSession\"]"),
            "{with}"
        );
        let value: serde_json::Value = serde_json::from_slice(with.as_bytes()).expect("JSON");
        assert_eq!(
            value["grants"]["actions"],
            serde_json::json!(["startSession"])
        );
        assert_eq!(
            value["grants"]["kinds"],
            serde_json::json!(["approval", "input"])
        );
    }

    #[test]
    fn welcome_acks_are_validated() {
        let mut valid = Vec::new();
        write_frame(&mut valid, br#"{"schemaVersion":1,"type":"welcomeAck"}"#).expect("frame");
        read_welcome_ack(&mut valid.as_slice()).expect("riscontro valido");

        for document in [
            br#"{"schemaVersion":2,"type":"welcomeAck"}"#.as_slice(),
            br#"{"schemaVersion":1,"type":"welcome"}"#.as_slice(),
            br#"{"schemaVersion":1,"type":"welcomeAck","extra":true}"#.as_slice(),
            br#"{"schemaVersion":1}"#.as_slice(),
            br#"[]"#.as_slice(),
        ] {
            let mut framed = Vec::new();
            write_frame(&mut framed, document).expect("frame");
            assert!(
                read_welcome_ack(&mut framed.as_slice()).is_err(),
                "riscontro accettato: {}",
                String::from_utf8_lossy(document)
            );
        }
    }

    #[test]
    fn the_debug_form_redacts_the_credential() {
        let text = format!("{:?}", prepared());
        assert!(!text.contains(&"ab".repeat(32)), "{text}");
        assert!(text.contains("<redatta>"), "{text}");
        assert!(text.contains("controller-1"), "{text}");
    }
}
