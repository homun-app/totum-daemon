//! Canale di prova del pairing su flussi di testo (D12 P3).
//!
//! `totum pair` guida la cerimonia su standard input e standard output con un
//! protocollo di una riga JSON per messaggio. Non è il canale del controller:
//! è il canale locale che il comando usa per parlare con un controller di
//! prova, e il QR, il client mobile e la rete restano fuori da D12. La
//! conferma locale non passa da questi flussi: arriva da un callback separato,
//! perché un controller non deve poter confermare al posto dell'utente.
//!
//! Messaggi dell'hub:
//!
//! - `window`: `pairingId`, `longCode`, `shortCode`, `salt`, `expiresAtMs`;
//! - `shareV`: `shareV`, `confirmV` — risposta al primo messaggio;
//! - `refused`: `attempts`, `maxAttempts` — scambio o conferma falliti;
//! - `verify`: `hubPublicKey`, `code`, `name`, `fingerprint`, `controllerId`;
//! - `confirmed`: `pairingId`, `nonce`, `state`, `mac`;
//! - `cancelled`: `reason` — `localConfirmation`, `controller`, `attempts`, e
//!   da AD-070 `alreadyPaired`, quando il telefono porta la chiave di una voce
//!   già attiva e va revocata dal computer;
//! - `error`: `code`, `detail`.
//!
//! Messaggi del controller: `share` (`code`, `shareP`), `confirm` (`confirmP`),
//! `payload` (messaggio cifrato del canale provvisorio) e `cancel`. Ogni riga
//! porta `schemaVersion` 1; campi sconosciuti o mancanti rifiutano il
//! messaggio senza cambiare stato.
//!
//! Il modulo non legge orologi: l'istante arriva da una funzione; i test usano
//! un clock controllato. La finestra scade come per ogni altra transizione e
//! i tentativi falliti sono persistiti prima di rispondere.

use std::error::Error;
use std::fmt;
use std::io::{BufRead, Write};

use serde::Deserialize;
use serde_json::{Value, json};

use super::ceremony::{self, CodeChoice, ControllerDescription, Session, Waiting};
use super::commit::{self, CommitError, Committed};
use super::{PairingError, Record, State, hex_lower, load, save};
use crate::controller_registry::ControllerGrants;
use crate::identity::{self, IdentityError};
use crate::journal::{Journal, JournalError};
use crate::platform::{self, SharedRoot, VerifiedRoot};

/// Limite di una riga del canale di prova.
pub const MAX_LINE_BYTES: usize = 64 * 1024;
/// Schema dei messaggi del canale di prova.
pub const CHANNEL_SCHEMA_VERSION: u64 = 1;

fn io_error(source: std::io::Error) -> FlowError {
    FlowError::Io(source)
}

/// Canale di una cerimonia: righe in ingresso e messaggi JSON in uscita.
///
/// Lo stesso driver serve il canale a standard input e output di D12 e le due
/// porte di rete di D12 P6. `recv` restituisce `None` alla chiusura del flusso
/// e [`FlowError::Expired`] quando un canale a scadenza raggiunge il termine
/// della finestra.
pub trait Channel {
    /// Prossima riga del controller, `None` alla chiusura.
    fn recv(&mut self) -> Result<Option<String>, FlowError>;
    /// Invia un messaggio al controller, una riga JSON.
    fn send(&mut self, value: &Value) -> Result<(), FlowError>;
}

/// Operazioni che il driver affida a chi lo ospita: persistenza del record,
/// conferma locale, commit e stato pubblicato.
pub trait Host {
    /// Radice verificata su cui la cerimonia legge l'identità dell'hub.
    fn verified_root(&self) -> &VerifiedRoot;
    /// Persiste il record corrente.
    fn persist(&mut self, record: &Record) -> Result<(), FlowError>;
    /// Il controller è proposto e la conferma locale è dovuta.
    fn awaiting(&mut self, pending: &Pending);
    /// La conferma locale è acquisita: il commit sta per iniziare.
    fn committing(&mut self, pairing_id: &str);
    /// Esegue il commit dell'associazione, che nasce con `grants`. La sessione
    /// e la descrizione sono consumate: dopo il commit il driver non le usa più.
    fn commit(
        &mut self,
        record: &mut Record,
        now_ms: u64,
        session: Session,
        description: ControllerDescription,
        grants: &ControllerGrants,
    ) -> Result<Committed, FlowError>;
    /// La cerimonia si è chiusa senza commit.
    fn cancelled(&mut self, _reason: &'static str) {}
    /// Il telefono porta la chiave di una voce già attiva (AD-070): la
    /// cerimonia sta per chiudersi con il motivo `alreadyPaired`, e qui si
    /// sanno quale voce e con quale nome.
    fn conflicted(&mut self, _controller_id: &str, _name: &str) {}
    /// La cerimonia è conclusa, con l'esito che il record porta.
    fn finished(&mut self, record: &Record);
}

/// Avvia la finestra e guida la cerimonia fino al commit o al rifiuto.
///
/// Il chiamante ha già acquisito il lock esclusivo della radice. Prima di
/// aprire una nuova finestra, un record `committing` rimasto da una caduta
/// viene riconciliato in avanti; una finestra `open` o `proposed` ancora viva
/// impedisce di aprirne un'altra. Un record terminale viene sostituito.
pub fn run<R, W, C, F>(
    shared: &SharedRoot,
    reader: &mut R,
    writer: &mut W,
    clock: C,
    confirm: F,
) -> Result<FlowOutcome, FlowError>
where
    R: BufRead,
    W: Write,
    C: Fn() -> u64,
    F: FnOnce(&Pending) -> bool,
{
    let (mut journal, _) = Journal::open(shared.clone()).map_err(FlowError::Journal)?;

    if let Some(mut record) = load(shared.verified_root()).map_err(FlowError::Pairing)?
        && record.state() == State::Committing
    {
        commit::reconcile(shared, &mut record, clock(), &mut journal, None)
            .map_err(FlowError::Commit)?;
    }
    if let Some(mut record) = load(shared.verified_root()).map_err(FlowError::Pairing)? {
        if record.expire_if_due(clock()) {
            save(shared.verified_root(), &record).map_err(FlowError::Pairing)?;
        }
        match record.state() {
            State::Open | State::Proposed | State::Committing => {
                return Err(FlowError::AlreadyOpen {
                    state: record.state(),
                });
            }
            _ => {}
        }
    }

    let mut record = Record::start(clock()).map_err(FlowError::Pairing)?;
    save(shared.verified_root(), &record).map_err(FlowError::Pairing)?;
    let codes = ceremony::codes(&record).map_err(FlowError::Ceremony)?;
    let mut channel = StdioChannel { reader, writer };
    channel.send(&json!({
        "schemaVersion": CHANNEL_SCHEMA_VERSION,
        "kind": "window",
        "pairingId": record.pairing_id(),
        "longCode": codes.long(),
        "shortCode": codes.short(),
        "salt": record.salt(),
        "expiresAtMs": record.expires_at_ms(),
    }))?;
    let mut host = JournalHost {
        shared,
        journal: &mut journal,
    };
    run_channel(
        &mut record,
        &mut channel,
        clock,
        // La console a stdio non sceglie permessi (AD-071): l'associazione
        // nasce con l'insieme vuoto, e `totum controllers grants` li dà poi.
        |pending| confirm(pending).then(ControllerGrants::none),
        &mut host,
    )
}

/// Guida la cerimonia su un canale, con il record già creato e persistito.
///
/// Il driver non emette il messaggio `window`: chi lo chiama ha già consegnato
/// la finestra — a standard output con i due codici, oppure sulla porta
/// manuale senza codici, oppure nel QR. Ogni transizione del record passa da
/// [`Host::persist`], ogni esito terminale da [`Host::finished`]. `confirm` è
/// la conferma locale: `Some` con i grant scelti accetta, `None` rifiuta.
pub fn run_channel<C, F, H, T>(
    record: &mut Record,
    channel: &mut T,
    clock: C,
    confirm: F,
    host: &mut H,
) -> Result<FlowOutcome, FlowError>
where
    C: Fn() -> u64,
    F: FnOnce(&Pending) -> Option<ControllerGrants>,
    H: Host,
    T: Channel,
{
    let mut waiting: Option<Waiting> = None;
    let mut session: Option<Session> = None;

    loop {
        let now = clock();
        if record.expire_if_due(now) {
            host.persist(record)?;
            channel.send(&json!({"schemaVersion": CHANNEL_SCHEMA_VERSION, "kind": "error", "code": "expired"}))?;
            host.finished(record);
            return Err(FlowError::Expired);
        }
        let line = match channel.recv() {
            Ok(Some(line)) => line,
            Ok(None) => {
                cancel_record(record, clock()).map_err(FlowError::Pairing)?;
                host.cancelled("linkLost");
                host.persist(record)?;
                host.finished(record);
                return Err(FlowError::Closed);
            }
            Err(FlowError::Expired) => {
                record.expire_if_due(clock());
                host.persist(record)?;
                let _ = channel.send(&json!({
                    "schemaVersion": CHANNEL_SCHEMA_VERSION,
                    "kind": "error",
                    "code": "expired",
                }));
                host.finished(record);
                return Err(FlowError::Expired);
            }
            Err(error) => {
                cancel_record(record, clock()).map_err(FlowError::Pairing)?;
                host.cancelled("linkLost");
                host.persist(record)?;
                host.finished(record);
                return Err(error);
            }
        };
        let message: Incoming = match parse_message(&line) {
            Ok(message) => message,
            Err(ParseFailure::UnknownField { field }) => {
                channel.send(&json!({
                    "schemaVersion": CHANNEL_SCHEMA_VERSION,
                    "kind": "error",
                    "code": "invalidMessage",
                    "detail": format!("campo sconosciuto: {field}"),
                }))?;
                continue;
            }
            Err(ParseFailure::Invalid { detail }) => {
                channel.send(&json!({
                    "schemaVersion": CHANNEL_SCHEMA_VERSION,
                    "kind": "error",
                    "code": "invalidMessage",
                    "detail": detail,
                }))?;
                continue;
            }
        };
        if message.schema_version() != CHANNEL_SCHEMA_VERSION {
            channel.send(&json!({
                "schemaVersion": CHANNEL_SCHEMA_VERSION,
                "kind": "error",
                "code": "unsupportedSchema",
            }))?;
            continue;
        }
        match message {
            Incoming::Share { code, share_p, .. } => {
                let choice = match code.as_str() {
                    "long" => CodeChoice::Long,
                    "short" => CodeChoice::Short,
                    _ => {
                        send_line(channel, "error", "invalidCode")?;
                        continue;
                    }
                };
                let Some(share_p) = decode_hex(&share_p) else {
                    send_line(channel, "error", "invalidMessage")?;
                    continue;
                };
                match ceremony::start(record, clock(), choice, &share_p) {
                    Ok((response, next)) => {
                        waiting = Some(next);
                        session = None;
                        channel.send(&json!({
                            "schemaVersion": CHANNEL_SCHEMA_VERSION,
                            "kind": "shareV",
                            "shareV": hex_lower(&response.share_v),
                            "confirmV": hex_lower(&response.confirm_v),
                        }))?;
                    }
                    Err(ceremony::CeremonyError::State(PairingError::Expired)) => {
                        host.persist(record)?;
                        channel.send(&json!({"schemaVersion": CHANNEL_SCHEMA_VERSION, "kind": "error", "code": "expired"}))?;
                        host.finished(record);
                        return Err(FlowError::Expired);
                    }
                    Err(ceremony::CeremonyError::State(error)) => {
                        return Err(FlowError::Pairing(error));
                    }
                    Err(_) => {
                        if refuse(host, record, clock(), channel)? {
                            host.cancelled("attempts");
                            host.finished(record);
                            return Err(FlowError::AttemptsExhausted);
                        }
                    }
                }
            }
            Incoming::Confirm { confirm_p, .. } => {
                let Some(waiting_now) = waiting.take() else {
                    send_line(channel, "error", "noExchange")?;
                    continue;
                };
                let Some(confirm_p) = decode_hex(&confirm_p) else {
                    send_line(channel, "error", "invalidMessage")?;
                    continue;
                };
                match waiting_now.finish(&confirm_p) {
                    Ok(next) => session = Some(next),
                    Err(ceremony::CeremonyError::ConfirmationFailed) => {
                        if refuse(host, record, clock(), channel)? {
                            host.cancelled("attempts");
                            host.finished(record);
                            return Err(FlowError::AttemptsExhausted);
                        }
                    }
                    Err(ceremony::CeremonyError::State(error)) => {
                        return Err(FlowError::Pairing(error));
                    }
                    Err(error) => return Err(FlowError::Ceremony(error)),
                }
            }
            Incoming::Payload { message, .. } => {
                if session.is_none() {
                    send_line(channel, "error", "noSession")?;
                    continue;
                }
                let Some(message) = decode_hex(&message) else {
                    send_line(channel, "error", "invalidMessage")?;
                    continue;
                };
                let open_session = session.as_ref().expect("sessione verificata");
                let description = match open_session.open(&message) {
                    Ok(description) => description,
                    Err(ceremony::CeremonyError::State(error)) => {
                        return Err(FlowError::Pairing(error));
                    }
                    Err(_) => {
                        if refuse(host, record, clock(), channel)? {
                            host.cancelled("attempts");
                            host.finished(record);
                            return Err(FlowError::AttemptsExhausted);
                        }
                        continue;
                    }
                };
                let mut id = [0u8; super::PAIRING_ID_BYTES];
                platform::random_bytes(&mut id).map_err(FlowError::Platform)?;
                let now = clock();
                match record.propose(now, description.proposal(id)) {
                    Ok(()) => {}
                    Err(PairingError::Expired) | Err(PairingError::AlreadyResolved { .. }) => {
                        host.persist(record)?;
                        channel.send(&json!({"schemaVersion": CHANNEL_SCHEMA_VERSION, "kind": "error", "code": "expired"}))?;
                        host.finished(record);
                        return Err(FlowError::Expired);
                    }
                    Err(error) => return Err(FlowError::Pairing(error)),
                }
                host.persist(record)?;
                let hub_public_key =
                    identity::hub_public_key(host.verified_root()).map_err(FlowError::Identity)?;
                let code = open_session
                    .verification_code(&hub_public_key, description.public_key())
                    .map_err(FlowError::Ceremony)?;
                let pending = Pending {
                    pairing_id: record.pairing_id().to_owned(),
                    controller_id: record
                        .controller()
                        .map(|controller| controller.id.clone())
                        .unwrap_or_default(),
                    name: description.name().to_owned(),
                    fingerprint: description.fingerprint(),
                    code: code.clone(),
                    hub_public_key: hex_lower(&hub_public_key),
                };
                channel.send(&json!({
                    "schemaVersion": CHANNEL_SCHEMA_VERSION,
                    "kind": "verify",
                    "pairingId": pending.pairing_id,
                    "hubPublicKey": pending.hub_public_key,
                    "code": pending.code,
                    "name": pending.name,
                    "fingerprint": pending.fingerprint,
                    "controllerId": pending.controller_id,
                }))?;
                host.awaiting(&pending);
                let Some(grants) = confirm(&pending) else {
                    if record.expire_if_due(clock()) {
                        host.persist(record)?;
                        let _ = channel.send(&json!({
                            "schemaVersion": CHANNEL_SCHEMA_VERSION,
                            "kind": "error",
                            "code": "expired",
                        }));
                        host.cancelled("expired");
                        host.finished(record);
                        return Err(FlowError::Expired);
                    }
                    host.cancelled("localConfirmation");
                    cancel_record(record, clock()).map_err(FlowError::Pairing)?;
                    host.persist(record)?;
                    channel.send(&json!({
                        "schemaVersion": CHANNEL_SCHEMA_VERSION,
                        "kind": "cancelled",
                        "reason": "localConfirmation",
                    }))?;
                    host.finished(record);
                    return Err(FlowError::Refused);
                };
                host.committing(record.pairing_id());
                let open_session = session.take().expect("sessione verificata");
                let committed =
                    match host.commit(record, clock(), open_session, description, &grants) {
                        Ok(committed) => committed,
                        Err(FlowError::Commit(CommitError::Conflict {
                            controller_id,
                            name,
                        })) => {
                            // AD-070: una voce attiva porta la stessa chiave. Il
                            // telefono lo sa dal motivo, il computer dalla voce.
                            host.conflicted(&controller_id, &name);
                            host.cancelled("alreadyPaired");
                            cancel_record(record, clock()).map_err(FlowError::Pairing)?;
                            host.persist(record)?;
                            channel.send(&json!({
                                "schemaVersion": CHANNEL_SCHEMA_VERSION,
                                "kind": "cancelled",
                                "reason": "alreadyPaired",
                            }))?;
                            host.finished(record);
                            return Err(FlowError::AlreadyPaired {
                                controller_id,
                                name,
                            });
                        }
                        Err(error) => return Err(error),
                    };
                channel.send(&json!({
                    "schemaVersion": CHANNEL_SCHEMA_VERSION,
                    "kind": "confirmed",
                    "pairingId": record.pairing_id(),
                    "nonce": committed.outcome.nonce,
                    "state": "confirmed",
                    "mac": committed.outcome.mac,
                }))?;
                host.finished(record);
                return Ok(FlowOutcome {
                    pairing_id: record.pairing_id().to_owned(),
                    committed,
                });
            }
            Incoming::Cancel { .. } => {
                host.cancelled("controller");
                cancel_record(record, clock()).map_err(FlowError::Pairing)?;
                host.persist(record)?;
                channel.send(&json!({
                    "schemaVersion": CHANNEL_SCHEMA_VERSION,
                    "kind": "cancelled",
                    "reason": "controller",
                }))?;
                host.finished(record);
                return Err(FlowError::Cancelled);
            }
        }
    }
}

/// Annulla una finestra aperta o proposta, sotto il lock già acquisito.
///
/// Un record `committing` viene prima riconciliato in avanti, perché la
/// conferma locale è già avvenuta; un record terminale non cambia. Restituisce
/// lo stato corrente, o `None` se non esiste alcun record.
pub fn cancel(shared: &SharedRoot, now_ms: u64) -> Result<Option<State>, FlowError> {
    let Some(mut record) = load(shared.verified_root()).map_err(FlowError::Pairing)? else {
        return Ok(None);
    };
    if record.state() == State::Committing {
        let (mut journal, _) = Journal::open(shared.clone()).map_err(FlowError::Journal)?;
        commit::reconcile(shared, &mut record, now_ms, &mut journal, None)
            .map_err(FlowError::Commit)?;
    }
    if matches!(record.state(), State::Open | State::Proposed) {
        cancel_record(&mut record, now_ms).map_err(FlowError::Pairing)?;
        save(shared.verified_root(), &record).map_err(FlowError::Pairing)?;
    }
    Ok(Some(record.state()))
}

/// Annulla se possibile; una finestra nel frattempo scaduta resta scaduta.
fn cancel_record(record: &mut Record, now_ms: u64) -> Result<(), PairingError> {
    match record.cancel(now_ms) {
        Ok(()) => Ok(()),
        Err(PairingError::AlreadyResolved { .. }) => Ok(()),
        Err(error) => Err(error),
    }
}

fn refuse<H: Host, T: Channel>(
    host: &mut H,
    record: &mut Record,
    now_ms: u64,
    channel: &mut T,
) -> Result<bool, FlowError> {
    // L'ultimo tentativo annulla il record ma il controller deve comunque
    // leggere il rifiuto e la chiusura: il conteggio è già stato persistito.
    match record.refuse(now_ms) {
        Ok(()) | Err(PairingError::AttemptsExhausted { .. }) => {}
        Err(error) => return Err(FlowError::Pairing(error)),
    }
    host.persist(record)?;
    channel.send(&json!({
        "schemaVersion": CHANNEL_SCHEMA_VERSION,
        "kind": "refused",
        "attempts": record.attempts(),
        "maxAttempts": super::MAX_ATTEMPTS,
    }))?;
    if record.state() == State::Cancelled {
        channel.send(&json!({
            "schemaVersion": CHANNEL_SCHEMA_VERSION,
            "kind": "cancelled",
            "reason": "attempts",
        }))?;
        return Ok(true);
    }
    Ok(false)
}

/// Canale a standard input e output del comando `totum pair`.
struct StdioChannel<'a, R: BufRead, W: Write> {
    reader: &'a mut R,
    writer: &'a mut W,
}

impl<R: BufRead, W: Write> Channel for StdioChannel<'_, R, W> {
    fn recv(&mut self) -> Result<Option<String>, FlowError> {
        read_line(self.reader)
    }

    fn send(&mut self, value: &Value) -> Result<(), FlowError> {
        emit(self.writer, value.clone())
    }
}

/// Ospite del canale a standard input e output: journal proprio, commit sul
/// journal, nessuno stato pubblicato.
struct JournalHost<'a> {
    shared: &'a SharedRoot,
    journal: &'a mut Journal,
}

impl Host for JournalHost<'_> {
    fn verified_root(&self) -> &VerifiedRoot {
        self.shared.verified_root()
    }

    fn persist(&mut self, record: &Record) -> Result<(), FlowError> {
        save(self.shared.verified_root(), record)
            .map(|_| ())
            .map_err(FlowError::Pairing)
    }

    fn awaiting(&mut self, _pending: &Pending) {}

    fn committing(&mut self, _pairing_id: &str) {}

    fn commit(
        &mut self,
        record: &mut Record,
        now_ms: u64,
        session: Session,
        description: ControllerDescription,
        grants: &ControllerGrants,
    ) -> Result<Committed, FlowError> {
        commit::run(
            self.shared,
            record,
            now_ms,
            &session,
            &description,
            grants,
            self.journal,
            None,
        )
        .map_err(FlowError::Commit)
    }

    fn finished(&mut self, _record: &Record) {}
}

fn send_line<T: Channel>(channel: &mut T, kind: &str, code: &str) -> Result<(), FlowError> {
    channel.send(&json!({"schemaVersion": CHANNEL_SCHEMA_VERSION, "kind": kind, "code": code}))
}

fn emit<W: Write>(writer: &mut W, value: Value) -> Result<(), FlowError> {
    let line = serde_json::to_string(&value).map_err(|error| FlowError::Serialize {
        detail: error.to_string(),
    })?;
    writer.write_all(line.as_bytes()).map_err(io_error)?;
    writer.write_all(b"\n").map_err(io_error)?;
    writer.flush().map_err(io_error)
}

fn read_line<R: BufRead>(reader: &mut R) -> Result<Option<String>, FlowError> {
    let mut line = Vec::new();
    loop {
        let buffer = reader.fill_buf().map_err(io_error)?;
        if buffer.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                finish_line(line)
            };
        }
        let (found, used) = match buffer.iter().position(|byte| *byte == b'\n') {
            Some(index) => (true, index + 1),
            None => (false, buffer.len()),
        };
        if line.len() + used > MAX_LINE_BYTES {
            return Err(FlowError::LineTooLong);
        }
        line.extend_from_slice(&buffer[..used]);
        reader.consume(used);
        if found {
            return finish_line(line);
        }
    }
}

fn finish_line(line: Vec<u8>) -> Result<Option<String>, FlowError> {
    let text = String::from_utf8(line).map_err(|_| FlowError::InvalidMessage)?;
    let text = text.trim_end_matches(['\n', '\r']).trim();
    if text.is_empty() {
        return Err(FlowError::InvalidMessage);
    }
    Ok(Some(text.to_owned()))
}

fn decode_hex(value: &str) -> Option<Vec<u8>> {
    if value.is_empty() || !value.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(value.len() / 2);
    for pair in value.as_bytes().chunks_exact(2) {
        let high = lowercase_hex(pair[0])?;
        let low = lowercase_hex(pair[1])?;
        bytes.push((high << 4) | low);
    }
    Some(bytes)
}

fn lowercase_hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

/// Dati mostrati alla conferma locale.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pending {
    pairing_id: String,
    controller_id: String,
    name: String,
    fingerprint: String,
    code: String,
    hub_public_key: String,
}

impl Pending {
    /// Identificativo della cerimonia.
    pub fn pairing_id(&self) -> &str {
        &self.pairing_id
    }

    /// Identificativo scelto dall'hub per il controller.
    pub fn controller_id(&self) -> &str {
        &self.controller_id
    }

    /// Nome dichiarato dal controller.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Impronta della chiave pubblica del controller.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Codice di verifica di 8 cifre.
    pub fn code(&self) -> &str {
        &self.code
    }

    /// Chiave pubblica compressa dell'hub, esadecimale minuscolo.
    pub fn hub_public_key(&self) -> &str {
        &self.hub_public_key
    }
}

/// Esito di una cerimonia conclusa.
#[derive(Clone, Debug)]
pub struct FlowOutcome {
    /// Identificativo della cerimonia.
    pub pairing_id: String,
    /// Commit dell'associazione.
    pub committed: commit::Committed,
}

/// Errore del canale di prova.
#[derive(Debug)]
pub enum FlowError {
    /// Lettura o scrittura dei flussi fallita.
    Io(std::io::Error),
    /// Journal non apribile o non scrivibile.
    Journal(JournalError),
    /// Record del pairing rifiutato.
    Pairing(PairingError),
    /// Cerimonia rifiutata o non stabilita.
    Ceremony(ceremony::CeremonyError),
    /// Commit o riconciliazione falliti.
    Commit(CommitError),
    /// Chiave pubblica dell'hub non disponibile.
    Identity(IdentityError),
    /// Un lavoro affidato al thread dell'hub è fallito o non ha risposto.
    Remote { detail: String },
    /// Radice o entropia non disponibili.
    Platform(platform::PlatformError),
    /// Esiste una finestra ancora viva.
    AlreadyOpen { state: State },
    /// Il telefono porta la chiave di una voce attiva (AD-070): la cerimonia
    /// è chiusa col motivo `alreadyPaired` e nessuna associazione è scritta.
    AlreadyPaired {
        /// Identificativo della voce attiva.
        controller_id: String,
        /// Nome della voce attiva.
        name: String,
    },
    /// Il controller ha chiuso il flusso senza concludere.
    Closed,
    /// La conferma locale ha rifiutato l'associazione.
    Refused,
    /// Il controller ha annullato.
    Cancelled,
    /// Finestra scaduta.
    Expired,
    /// Tentativi esauriti.
    AttemptsExhausted,
    /// Riga oltre il limite o non testuale.
    LineTooLong,
    /// Riga non interpretabile come messaggio.
    InvalidMessage,
    /// Riga non codificabile.
    Serialize { detail: String },
}

impl fmt::Display for FlowError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "canale di prova: {error}"),
            Self::Journal(error) => write!(formatter, "journal: {error}"),
            Self::Pairing(error) => write!(formatter, "record del pairing: {error}"),
            Self::Ceremony(error) => write!(formatter, "cerimonia: {error}"),
            Self::Commit(error) => write!(formatter, "commit: {error}"),
            Self::Identity(error) => write!(formatter, "identità: {error}"),
            Self::Remote { detail } => write!(formatter, "thread dell'hub: {detail}"),
            Self::Platform(error) => write!(formatter, "radice di stato: {error}"),
            Self::AlreadyOpen { state } => {
                write!(formatter, "finestra di pairing ancora presente: {state:?}")
            }
            Self::AlreadyPaired { name, .. } => write!(
                formatter,
                "chiave già di un telefono attivo ({name}): revocalo da questo computer"
            ),
            Self::Closed => write!(formatter, "il controller ha chiuso il canale"),
            Self::Refused => write!(formatter, "associazione rifiutata dalla conferma locale"),
            Self::Cancelled => write!(formatter, "pairing annullato"),
            Self::Expired => write!(formatter, "finestra scaduta"),
            Self::AttemptsExhausted => write!(formatter, "tentativi esauriti"),
            Self::LineTooLong => write!(formatter, "riga oltre il limite del canale"),
            Self::InvalidMessage => write!(formatter, "messaggio non valido"),
            Self::Serialize { detail } => write!(formatter, "messaggio non codificabile: {detail}"),
        }
    }
}

impl Error for FlowError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Journal(error) => Some(error),
            Self::Pairing(error) => Some(error),
            Self::Ceremony(error) => Some(error),
            Self::Commit(error) => Some(error),
            Self::Identity(error) => Some(error),
            Self::Platform(error) => Some(error),
            _ => None,
        }
    }
}

enum ParseFailure {
    UnknownField { field: String },
    Invalid { detail: String },
}

/// Interpreta una riga del canale e rifiuta i campi che il tipo non prevede.
///
/// `serde` non ammette `deny_unknown_fields` con l'etichettatura interna, e il
/// canale di prova deve comunque respingere un messaggio che porta campi non
/// concordati: l'allowlist è per tipo di messaggio.
fn parse_message(line: &str) -> Result<Incoming, ParseFailure> {
    let value: Value = serde_json::from_str(line).map_err(|error| ParseFailure::Invalid {
        detail: error.to_string(),
    })?;
    let Some(object) = value.as_object() else {
        return Err(ParseFailure::Invalid {
            detail: "atteso un oggetto JSON".to_owned(),
        });
    };
    let kind = object
        .get("kind")
        .and_then(Value::as_str)
        .ok_or(ParseFailure::Invalid {
            detail: "campo kind mancante".to_owned(),
        })?;
    let allowed: &[&str] = match kind {
        "share" => &["schemaVersion", "kind", "code", "shareP"],
        "confirm" => &["schemaVersion", "kind", "confirmP"],
        "payload" => &["schemaVersion", "kind", "message"],
        "cancel" => &["schemaVersion", "kind"],
        other => {
            return Err(ParseFailure::Invalid {
                detail: format!("tipo di messaggio sconosciuto: {other}"),
            });
        }
    };
    if let Some(field) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(ParseFailure::UnknownField {
            field: field.clone(),
        });
    }
    serde_json::from_value(value).map_err(|error| ParseFailure::Invalid {
        detail: error.to_string(),
    })
}

/// Messaggio del controller, con il discriminante `kind`.
#[derive(Deserialize)]
#[serde(tag = "kind")]
enum Incoming {
    #[serde(rename = "share")]
    Share {
        #[serde(rename = "schemaVersion")]
        schema_version: u64,
        code: String,
        #[serde(rename = "shareP")]
        share_p: String,
    },
    #[serde(rename = "confirm")]
    Confirm {
        #[serde(rename = "schemaVersion")]
        schema_version: u64,
        #[serde(rename = "confirmP")]
        confirm_p: String,
    },
    #[serde(rename = "payload")]
    Payload {
        #[serde(rename = "schemaVersion")]
        schema_version: u64,
        message: String,
    },
    #[serde(rename = "cancel")]
    Cancel {
        #[serde(rename = "schemaVersion")]
        schema_version: u64,
    },
}

impl Incoming {
    fn schema_version(&self) -> u64 {
        match self {
            Self::Share { schema_version, .. }
            | Self::Confirm { schema_version, .. }
            | Self::Payload { schema_version, .. }
            | Self::Cancel { schema_version } => *schema_version,
        }
    }
}
