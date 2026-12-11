//! Cerimonia SPAKE2+ del pairing (D12 P2).
//!
//! La cerimonia è locale e di libreria: nessun trasporto, nessun comando e
//! nessun collegamento al daemon residente. Il ruolo dell'hub è il Verifier di
//! SPAKE2+; il controller è il Prover e, in P2, viene simulato dai test con
//! `pakery_spake2plus::Prover`.
//!
//! Passi coperti da questo modulo:
//!
//! 1. i codici derivano dalla challenge del record: quello lungo è la
//!    challenge in esadecimale minuscolo (64 caratteri, per il QR), quello
//!    breve è di 6 cifre ed è derivato con HMAC-SHA256 dalla challenge;
//! 2. la password è rafforzata con PBKDF2-HMAC-SHA256, 1000 iterazioni e il
//!    `salt` del record, secondo la composizione di RFC 9383 §3.2, e i due
//!    scalari `w0` e `w1` derivano dalle due metà dell'uscita;
//! 3. il verifier SPAKE2+ (`w0`, `L`) si ricalcola in modo deterministico dai
//!    codici e dal `salt`, quindi non è persistito;
//! 4. il controller dichiara con [`CodeChoice`] quale codice ha usato: l'hub
//!    deriva soltanto quel verifier e risparmia il doppio scambio; la
//!    dichiarazione rivela solo il tipo del codice, non il codice;
//! 5. dal segreto condiviso, con HKDF-SHA256 senza sale, derivano la chiave
//!    del canale provvisorio AES-256-GCM, quella di recupero (usata da P3) e
//!    quella del codice di verifica;
//! 6. il canale trasporta la descrizione del controller (nome e chiave
//!    pubblica P-256 compressa), e il codice di verifica di 8 cifre lega le
//!    due chiavi pubbliche al segreto condiviso.
//!
//! Il codice di verifica usa `K_shared` al posto del digest del transcript di
//! E2: `pakery-spake2plus` non espone il transcript, e `K_shared` lo impegna
//! per costruzione. La deviazione è registrata in `docs/d12-pairing.md`.
//!
//! Questo modulo non conta i tentativi e non cambia lo stato del record: dopo
//! un [`CeremonyError::ConfirmationFailed`] il chiamante conta un tentativo
//! con [`Record::refuse`], e dopo un successo propone il controller con
//! [`Record::propose`], come prescrive la macchina degli stati di P1.

use std::error::Error;
use std::fmt;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use pakery_core::crypto::CpaceGroup;
use pakery_crypto::Spake2PlusP256;
use pakery_spake2plus::{Spake2PlusCiphersuite, Verifier, VerifierState, compute_verifier};
use rand_core::{Infallible, TryCryptoRng, TryRng};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::{
    CHALLENGE_BYTES, FINGERPRINT_BYTES, OUTCOME_NONCE_BYTES, PAIRING_ID_BYTES, PairingError,
    Proposal, Record, SALT_BYTES, State, hex_lower,
};
use crate::controller_registry::MAX_NAME_CHARS;
use crate::platform::{self, PlatformError};

/// Suite di RFC 9383: P-256, SHA-256, HKDF-SHA256 e HMAC-SHA256.
type Suite = Spake2PlusP256;
type SuiteGroup = <Suite as Spake2PlusCiphersuite>::Group;
type Scalar = <SuiteGroup as CpaceGroup>::Scalar;

/// Lunghezza del codice lungo: la challenge in esadecimale minuscolo.
pub const LONG_CODE_CHARS: usize = CHALLENGE_BYTES * 2;
/// Cifre del codice breve.
pub const SHORT_CODE_DIGITS: usize = 6;
/// Iterazioni del rafforzamento PBKDF2-HMAC-SHA256.
pub const PBKDF2_ROUNDS: u32 = 1_000;
/// Lunghezza della chiave del canale provvisorio.
pub const CHANNEL_KEY_BYTES: usize = 32;
/// Lunghezza della chiave di recupero (P3).
pub const RECOVERY_KEY_BYTES: usize = 32;
/// Lunghezza della chiave del codice di verifica.
pub const VERIFY_KEY_BYTES: usize = 32;
/// Lunghezza della nonce AES-GCM del canale.
pub const CHANNEL_NONCE_BYTES: usize = 12;
/// Lunghezza massima del testo in chiaro del canale.
pub const MAX_CHANNEL_PLAINTEXT_BYTES: usize = 4096;
/// Lunghezza della chiave pubblica compressa del controller.
pub const CONTROLLER_PUBLIC_KEY_BYTES: usize = 33;
/// Cifre del codice di verifica.
pub const VERIFICATION_CODE_DIGITS: usize = 8;
/// Schema del documento che viaggia nel canale.
pub const PAYLOAD_SCHEMA_VERSION: u64 = 1;

const AEAD_LABEL: &str = "totum-e2/v1/pairing-channel/aead-key";
const RECOVERY_LABEL: &str = "totum-e2/v1/recovery/mac-key";
const VERIFY_LABEL: &str = "totum-e2/v1/verify/mac-key";
const SHORT_CODE_LABEL: &[u8] = b"totum-e2/v1/pairing/short-code";
const CONTEXT_PREFIX: &str = "totum-e2/v1/pairing;id=";
const ID_PROVER: &[u8] = b"totum-controller";
const ID_VERIFIER: &[u8] = b"totum-hub";

/// Byte estratti dalla sorgente di sistema per la cerimonia.
///
/// `pakery-spake2plus` richiede un generatore infallibile ma la sorgente di
/// `platform` può fallire: il buffer viene quindi riempito all'apertura e ogni
/// estrazione consuma una porzione. La dimensione copre ampiamente le due
/// estrazioni di uno scalare (32 byte ciascuna, con raro ridisegno); esaurirlo
/// è un errore di programmazione e interrompe la cerimonia con un panic
/// esplicito, come ammette il contratto di `rand_core` per i generatori
/// infallibili.
const RNG_BUFFER_BYTES: usize = 512;

/// Generatore della cerimonia sopra la sorgente di entropia di `platform`.
pub struct PlatformRng {
    bytes: Zeroizing<Vec<u8>>,
    offset: usize,
}

impl PlatformRng {
    /// Estrae il buffer dalla sorgente di sistema.
    pub fn new() -> Result<Self, CeremonyError> {
        let mut bytes = Zeroizing::new(vec![0u8; RNG_BUFFER_BYTES]);
        platform::random_bytes(&mut bytes).map_err(CeremonyError::Entropy)?;
        Ok(Self { bytes, offset: 0 })
    }
}

impl TryRng for PlatformRng {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        let mut bytes = [0u8; 4];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        let mut bytes = [0u8; 8];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u64::from_le_bytes(bytes))
    }

    fn try_fill_bytes(&mut self, destination: &mut [u8]) -> Result<(), Self::Error> {
        let end = self.offset + destination.len();
        assert!(
            end <= self.bytes.len(),
            "la cerimonia ha esaurito il buffer di entropia"
        );
        destination.copy_from_slice(&self.bytes[self.offset..end]);
        self.offset = end;
        Ok(())
    }
}

impl TryCryptoRng for PlatformRng {}

/// Codice dichiarato dal controller.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodeChoice {
    /// Il codice lungo del QR.
    Long,
    /// Il codice breve inserito a mano.
    Short,
}

/// I due codici della finestra, derivati dalla sola challenge.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Codes {
    long: String,
    short: String,
}

impl Codes {
    /// Codice lungo: la challenge in esadecimale minuscolo.
    pub fn long(&self) -> &str {
        &self.long
    }

    /// Codice breve: sei cifre decimali.
    pub fn short(&self) -> &str {
        &self.short
    }

    /// Codice corrispondente alla scelta dichiarata.
    pub fn choose(&self, choice: CodeChoice) -> &str {
        match choice {
            CodeChoice::Long => self.long(),
            CodeChoice::Short => self.short(),
        }
    }
}

/// Deriva i due codici dalla challenge del record.
pub fn codes(record: &Record) -> Result<Codes, CeremonyError> {
    let challenge = decode_hex(record.challenge(), CHALLENGE_BYTES)?;
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&challenge).map_err(|_| {
        CeremonyError::InvalidMaterial {
            detail: "HMAC non inizializzabile con la challenge".to_owned(),
        }
    })?;
    mac.update(SHORT_CODE_LABEL);
    let digest = mac.finalize().into_bytes();
    let mut prefix = [0u8; 8];
    prefix.copy_from_slice(&digest[..8]);
    let short = u64::from_be_bytes(prefix) % 10u64.pow(SHORT_CODE_DIGITS as u32);
    Ok(Codes {
        long: record.challenge().to_owned(),
        short: format!("{short:0width$}", width = SHORT_CODE_DIGITS),
    })
}

/// Scalari `w0` e `w1` derivati dalla password rafforzata.
pub struct Password {
    /// Scalare del verifier.
    pub w0: Scalar,
    /// Scalare del punto di registrazione.
    pub w1: Scalar,
}

impl fmt::Debug for Password {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Password(..)")
    }
}

/// Deriva `w0` e `w1` da un codice e dal `salt` del record.
///
/// La composizione dell'ingresso segue RFC 9383 §3.2 (lunghezze a 8 byte
/// little-endian e identità fisse) e le due metà da 40 byte dell'uscita
/// PBKDF2, con 320 bit ciascuna, sono ridotte modulo l'ordine del gruppo.
pub fn password_scalars(code: &str, salt_hex: &str) -> Result<Password, CeremonyError> {
    let salt = decode_hex(salt_hex, SALT_BYTES)?;
    let mut input = Zeroizing::new(Vec::new());
    push_len_prefixed(&mut input, code.as_bytes());
    push_len_prefixed(&mut input, ID_PROVER);
    push_len_prefixed(&mut input, ID_VERIFIER);
    let mut output = Zeroizing::new([0u8; 80]);
    pbkdf2::pbkdf2_hmac::<Sha256>(&input, &salt, PBKDF2_ROUNDS, &mut *output);
    let w0 = reduce_scalar(&output[..40])?;
    let w1 = reduce_scalar(&output[40..])?;
    Ok(Password { w0, w1 })
}

/// Punto di registrazione `L = w1*G` del verifier.
pub fn verifier_record(password: &Password) -> Vec<u8> {
    compute_verifier::<Suite>(&password.w1)
}

/// Contesto SPAKE2+ condiviso dalle due parti, legato alla cerimonia.
pub fn context(pairing_id: &str) -> Vec<u8> {
    format!("{CONTEXT_PREFIX}{pairing_id}").into_bytes()
}

/// Primo messaggio dell'hub: share del verifier e conferma.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Response {
    /// Share `Y` del verifier.
    pub share_v: Vec<u8>,
    /// Conferma `confirmV` sulle share.
    pub confirm_v: Vec<u8>,
}

/// Scambio avviato, in attesa della conferma del controller.
pub struct Waiting {
    state: VerifierState,
    context: Vec<u8>,
}

impl fmt::Debug for Waiting {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Waiting(..)")
    }
}

/// Avvia il ruolo di verifier dell'hub per la finestra indicata.
///
/// La finestra deve essere aperta e non scaduta: una scadenza sopraggiunta
/// porta il record a `expired` e restituisce [`PairingError::Expired`]. Il
/// chiamante persiste il record dopo la chiamata.
pub fn start(
    record: &mut Record,
    now_ms: u64,
    choice: CodeChoice,
    share_p: &[u8],
) -> Result<(Response, Waiting), CeremonyError> {
    if record.expire_if_due(now_ms) {
        return Err(CeremonyError::State(PairingError::Expired));
    }
    if record.state() != State::Open {
        return Err(CeremonyError::State(PairingError::NotOpen {
            state: record.state(),
        }));
    }
    let codes = codes(record)?;
    let password = password_scalars(codes.choose(choice), record.salt())?;
    let l_bytes = verifier_record(&password);
    let context = context(record.pairing_id());
    let mut rng = PlatformRng::new()?;
    let (share_v, confirm_v, state) = Verifier::<Suite>::start(
        share_p,
        &password.w0,
        &l_bytes,
        &context,
        ID_PROVER,
        ID_VERIFIER,
        &mut rng,
    )
    .map_err(|error| CeremonyError::Protocol {
        detail: error.to_string(),
    })?;
    Ok((Response { share_v, confirm_v }, Waiting { state, context }))
}

impl Waiting {
    /// Verifica la conferma del controller e deriva le chiavi della sessione.
    ///
    /// Una conferma che non verifica è un tentativo fallito: il chiamante
    /// conta il tentativo sul record. `confirmP` è confrontato in tempo
    /// costante dal crate SPAKE2+.
    pub fn finish(self, confirm_p: &[u8]) -> Result<Session, CeremonyError> {
        let output = self
            .state
            .finish(confirm_p)
            .map_err(|_| CeremonyError::ConfirmationFailed)?;
        Session::derive(output.session_key.as_bytes(), &self.context)
    }
}

/// Sessione stabilita: canale provvisorio e chiavi derivate dal segreto.
pub struct Session {
    aead_key: Zeroizing<[u8; CHANNEL_KEY_BYTES]>,
    recovery_key: Zeroizing<[u8; RECOVERY_KEY_BYTES]>,
    verify_key: Zeroizing<[u8; VERIFY_KEY_BYTES]>,
    shared: Zeroizing<Vec<u8>>,
    aad: Vec<u8>,
}

impl fmt::Debug for Session {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Session(..)")
    }
}

impl Session {
    fn derive(session_key: &[u8], context: &[u8]) -> Result<Self, CeremonyError> {
        let hkdf = Hkdf::<Sha256>::new(None, session_key);
        let mut aead_key = Zeroizing::new([0u8; CHANNEL_KEY_BYTES]);
        hkdf.expand(AEAD_LABEL.as_bytes(), &mut *aead_key)
            .map_err(|error| CeremonyError::KeyDerivation {
                detail: error.to_string(),
            })?;
        let mut recovery_key = Zeroizing::new([0u8; RECOVERY_KEY_BYTES]);
        hkdf.expand(RECOVERY_LABEL.as_bytes(), &mut *recovery_key)
            .map_err(|error| CeremonyError::KeyDerivation {
                detail: error.to_string(),
            })?;
        let mut verify_key = Zeroizing::new([0u8; VERIFY_KEY_BYTES]);
        hkdf.expand(VERIFY_LABEL.as_bytes(), &mut *verify_key)
            .map_err(|error| CeremonyError::KeyDerivation {
                detail: error.to_string(),
            })?;
        Ok(Self {
            aead_key,
            recovery_key,
            verify_key,
            shared: Zeroizing::new(session_key.to_vec()),
            aad: context.to_vec(),
        })
    }

    /// Cifra un messaggio del canale provvisorio con la nonce indicata.
    pub fn encrypt(
        &self,
        nonce: &[u8; CHANNEL_NONCE_BYTES],
        plaintext: &[u8],
    ) -> Result<Vec<u8>, CeremonyError> {
        if plaintext.len() > MAX_CHANNEL_PLAINTEXT_BYTES {
            return Err(CeremonyError::Channel {
                detail: format!("testo oltre {MAX_CHANNEL_PLAINTEXT_BYTES} byte"),
            });
        }
        let cipher = self.cipher()?;
        let sealed = cipher
            .encrypt(
                &Nonce::from(*nonce),
                Payload {
                    msg: plaintext,
                    aad: &self.aad,
                },
            )
            .map_err(|_| CeremonyError::Channel {
                detail: "cifratura rifiutata".to_owned(),
            })?;
        let mut message = Vec::with_capacity(CHANNEL_NONCE_BYTES + sealed.len());
        message.extend_from_slice(nonce);
        message.extend_from_slice(&sealed);
        Ok(message)
    }

    /// Decifra un messaggio del canale provvisorio.
    pub fn decrypt(&self, message: &[u8]) -> Result<Vec<u8>, CeremonyError> {
        if message.len() <= CHANNEL_NONCE_BYTES {
            return Err(CeremonyError::Channel {
                detail: "messaggio troppo corto".to_owned(),
            });
        }
        if message.len() > CHANNEL_NONCE_BYTES + MAX_CHANNEL_PLAINTEXT_BYTES + 16 {
            return Err(CeremonyError::Channel {
                detail: "messaggio oltre il limite del canale".to_owned(),
            });
        }
        let (nonce, sealed) = message.split_at(CHANNEL_NONCE_BYTES);
        let nonce: [u8; CHANNEL_NONCE_BYTES] = nonce.try_into().expect("lunghezza verificata");
        let cipher = self.cipher()?;
        cipher
            .decrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: sealed,
                    aad: &self.aad,
                },
            )
            .map_err(|_| CeremonyError::Channel {
                detail: "decifratura rifiutata".to_owned(),
            })
    }

    /// Apre e convalida la descrizione del controller dal canale.
    pub fn open(&self, message: &[u8]) -> Result<ControllerDescription, CeremonyError> {
        let plaintext = self.decrypt(message)?;
        let document: PayloadDocument =
            serde_json::from_slice(&plaintext).map_err(|error| CeremonyError::Payload {
                detail: error.to_string(),
            })?;
        ControllerDescription::from_document(document)
    }

    /// Codice di verifica di 8 cifre sulle due chiavi pubbliche.
    ///
    /// Il messaggio è `chiave hub ‖ chiave controller ‖ K_shared`; il
    /// troncamento dinamico segue RFC 4226 §5.3.
    pub fn verification_code(
        &self,
        hub_public_key: &[u8],
        controller_public_key: &[u8],
    ) -> Result<String, CeremonyError> {
        if hub_public_key.len() != CONTROLLER_PUBLIC_KEY_BYTES {
            return Err(CeremonyError::Payload {
                detail: "chiave pubblica dell'hub fuori formato".to_owned(),
            });
        }
        if controller_public_key.len() != CONTROLLER_PUBLIC_KEY_BYTES {
            return Err(CeremonyError::Payload {
                detail: "chiave pubblica del controller fuori formato".to_owned(),
            });
        }
        let mut mac =
            <Hmac<Sha256> as KeyInit>::new_from_slice(&*self.verify_key).map_err(|_| {
                CeremonyError::KeyDerivation {
                    detail: "HMAC non inizializzabile con la chiave di verifica".to_owned(),
                }
            })?;
        mac.update(hub_public_key);
        mac.update(controller_public_key);
        mac.update(&self.shared);
        let digest = mac.finalize().into_bytes();
        let offset = usize::from(digest[19] & 0x0f);
        let value = u32::from_be_bytes([
            digest[offset],
            digest[offset + 1],
            digest[offset + 2],
            digest[offset + 3],
        ]) & 0x7fff_ffff;
        let code = value % 10u32.pow(VERIFICATION_CODE_DIGITS as u32);
        Ok(format!("{code:0width$}", width = VERIFICATION_CODE_DIGITS))
    }

    /// Chiave di recupero dell'esito, consumata da P3.
    pub fn recovery_key(&self) -> &[u8] {
        &*self.recovery_key
    }

    fn cipher(&self) -> Result<Aes256Gcm, CeremonyError> {
        Aes256Gcm::new_from_slice(&*self.aead_key).map_err(|_| CeremonyError::KeyDerivation {
            detail: "chiave del canale fuori formato".to_owned(),
        })
    }
}

/// Descrizione convalidata del controller ricevuta nel canale.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ControllerDescription {
    name: String,
    public_key: [u8; CONTROLLER_PUBLIC_KEY_BYTES],
    recovery_nonce: [u8; OUTCOME_NONCE_BYTES],
}

impl ControllerDescription {
    fn from_document(document: PayloadDocument) -> Result<Self, CeremonyError> {
        if document.schema_version != PAYLOAD_SCHEMA_VERSION {
            return Err(CeremonyError::Payload {
                detail: format!(
                    "schema del payload non compreso: {}",
                    document.schema_version
                ),
            });
        }
        let count = document.name.chars().count();
        if count == 0 || count > MAX_NAME_CHARS {
            return Err(CeremonyError::Payload {
                detail: format!("nome vuoto o oltre {MAX_NAME_CHARS} caratteri"),
            });
        }
        if document.name.chars().any(char::is_control) {
            return Err(CeremonyError::Payload {
                detail: "il nome contiene caratteri di controllo".to_owned(),
            });
        }
        let bytes =
            decode_hex(&document.public_key, CONTROLLER_PUBLIC_KEY_BYTES).map_err(|error| {
                CeremonyError::Payload {
                    detail: error.to_string(),
                }
            })?;
        let mut public_key = [0u8; CONTROLLER_PUBLIC_KEY_BYTES];
        public_key.copy_from_slice(&bytes);
        let nonce = decode_hex(&document.recovery_nonce, OUTCOME_NONCE_BYTES).map_err(|error| {
            CeremonyError::Payload {
                detail: error.to_string(),
            }
        })?;
        let mut recovery_nonce = [0u8; OUTCOME_NONCE_BYTES];
        recovery_nonce.copy_from_slice(&nonce);
        let point =
            SuiteGroup::from_bytes(&public_key).map_err(|error| CeremonyError::Payload {
                detail: format!("chiave pubblica del controller rifiutata: {error}"),
            })?;
        if point.is_identity() {
            return Err(CeremonyError::Payload {
                detail: "chiave pubblica del controller identità".to_owned(),
            });
        }
        Ok(Self {
            name: document.name,
            public_key,
            recovery_nonce,
        })
    }

    /// Nome stampabile scelto dal controller.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Chiave pubblica compressa del controller.
    pub fn public_key(&self) -> &[u8] {
        &self.public_key
    }

    /// Nonce di recupero scelta dal controller e legata all'esito.
    pub fn recovery_nonce(&self) -> [u8; OUTCOME_NONCE_BYTES] {
        self.recovery_nonce
    }

    /// Impronta della chiave pubblica: `SHA-256[..8]` esadecimale minuscola.
    pub fn fingerprint(&self) -> String {
        let digest = Sha256::digest(self.public_key);
        hex_lower(&digest[..FINGERPRINT_BYTES])
    }

    /// Proposta per la conferma locale, con l'identificativo scelto dall'hub e
    /// la chiave pubblica che il canale userà per riconoscere il controller.
    pub fn proposal(&self, id: [u8; PAIRING_ID_BYTES]) -> Proposal {
        Proposal {
            id: hex_lower(&id),
            name: self.name.clone(),
            fingerprint: self.fingerprint(),
            public_key: Some(hex_lower(&self.public_key)),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PayloadDocument {
    #[serde(rename = "schemaVersion")]
    schema_version: u64,
    name: String,
    public_key: String,
    recovery_nonce: String,
}

fn push_len_prefixed(buffer: &mut Vec<u8>, value: &[u8]) {
    buffer.extend_from_slice(&(value.len() as u64).to_le_bytes());
    buffer.extend_from_slice(value);
}

fn reduce_scalar(bytes: &[u8]) -> Result<Scalar, CeremonyError> {
    let mut wide = [0u8; 64];
    let start = wide.len() - bytes.len();
    wide[start..].copy_from_slice(bytes);
    SuiteGroup::scalar_from_wide_bytes(&wide).map_err(|error| CeremonyError::InvalidMaterial {
        detail: format!("scalare SPAKE2+ non derivabile: {error}"),
    })
}

fn decode_hex(value: &str, bytes: usize) -> Result<Vec<u8>, CeremonyError> {
    if value.len() != bytes * 2
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(CeremonyError::InvalidMaterial {
            detail: format!("valore esadecimale minuscolo atteso di {} cifre", bytes * 2),
        });
    }
    let mut out = Vec::with_capacity(bytes);
    for pair in value.as_bytes().chunks_exact(2) {
        let high = (pair[0] as char).to_digit(16).expect("cifra verificata");
        let low = (pair[1] as char).to_digit(16).expect("cifra verificata");
        out.push(((high << 4) | low) as u8);
    }
    Ok(out)
}

/// Rifiuto della cerimonia.
#[derive(Debug)]
pub enum CeremonyError {
    /// La finestra non ammette lo scambio richiesto.
    State(PairingError),
    /// Il materiale del record o del codice non è utilizzabile.
    InvalidMaterial { detail: String },
    /// Lo scambio SPAKE2+ è stato rifiutato.
    Protocol { detail: String },
    /// La conferma del controller non verifica.
    ConfirmationFailed,
    /// Il canale provvisorio ha rifiutato il messaggio.
    Channel { detail: String },
    /// La descrizione del controller non è valida.
    Payload { detail: String },
    /// La derivazione delle chiavi è fallita.
    KeyDerivation { detail: String },
    /// La sorgente di entropia ha rifiutato la richiesta.
    Entropy(PlatformError),
}

impl fmt::Display for CeremonyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CeremonyError::State(error) => write!(formatter, "{error}"),
            CeremonyError::InvalidMaterial { detail } => {
                write!(formatter, "materiale della cerimonia non valido: {detail}")
            }
            CeremonyError::Protocol { detail } => {
                write!(formatter, "scambio SPAKE2+ rifiutato: {detail}")
            }
            CeremonyError::ConfirmationFailed => {
                formatter.write_str("conferma del controller non verificata")
            }
            CeremonyError::Channel { detail } => {
                write!(formatter, "canale provvisorio rifiutato: {detail}")
            }
            CeremonyError::Payload { detail } => {
                write!(formatter, "descrizione del controller rifiutata: {detail}")
            }
            CeremonyError::KeyDerivation { detail } => {
                write!(formatter, "derivazione delle chiavi fallita: {detail}")
            }
            CeremonyError::Entropy(error) => {
                write!(formatter, "sorgente di entropia non disponibile: {error}")
            }
        }
    }
}

impl Error for CeremonyError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            CeremonyError::State(error) => Some(error),
            CeremonyError::Entropy(error) => Some(error),
            _ => None,
        }
    }
}

impl From<PairingError> for CeremonyError {
    fn from(error: PairingError) -> Self {
        CeremonyError::State(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pairing::{CHALLENGE_BYTES, PAIRING_ID_BYTES, SALT_BYTES};

    fn record() -> Record {
        Record::start_with(
            0,
            [0x11; PAIRING_ID_BYTES],
            [0x22; CHALLENGE_BYTES],
            [0x33; SALT_BYTES],
        )
        .expect("record di prova")
    }

    #[test]
    fn codes_follow_the_challenge() {
        let record = record();
        let first_codes = codes(&record).expect("codici");
        assert_eq!(first_codes.long(), record.challenge());
        assert_eq!(first_codes.long().len(), LONG_CODE_CHARS);
        assert_eq!(first_codes.short().len(), SHORT_CODE_DIGITS);
        assert!(
            first_codes
                .short()
                .bytes()
                .all(|byte| byte.is_ascii_digit())
        );
        let other = Record::start_with(
            0,
            [0x11; PAIRING_ID_BYTES],
            [0x44; CHALLENGE_BYTES],
            [0x33; SALT_BYTES],
        )
        .expect("secondo record");
        let other_codes = codes(&other).expect("codici");
        assert_ne!(first_codes.short(), other_codes.short());
    }

    #[test]
    fn password_is_deterministic_and_domain_separated() {
        let record = record();
        let codes = codes(&record).expect("codici");
        let first = password_scalars(codes.long(), record.salt()).expect("scalari");
        let second = password_scalars(codes.long(), record.salt()).expect("scalari");
        assert_eq!(first.w0, second.w0);
        assert_eq!(first.w1, second.w1);
        assert_eq!(
            verifier_record(&first),
            verifier_record(&second),
            "il verifier è deterministico"
        );
        let short = password_scalars(codes.short(), record.salt()).expect("scalari");
        assert_ne!(first.w0, short.w0);
        assert_ne!(verifier_record(&first), verifier_record(&short));
        let other_salt = password_scalars(codes.long(), &"44".repeat(SALT_BYTES))
            .expect("scalari con altro sale");
        assert_ne!(first.w0, other_salt.w0);
    }

    #[test]
    fn password_refuses_malformed_material() {
        assert!(matches!(
            password_scalars("codice", "33"),
            Err(CeremonyError::InvalidMaterial { .. })
        ));
        assert!(matches!(
            password_scalars("codice", &"zz".repeat(SALT_BYTES)),
            Err(CeremonyError::InvalidMaterial { .. })
        ));
    }

    #[test]
    fn context_is_bound_to_the_pairing() {
        assert_eq!(
            String::from_utf8(context("11".repeat(PAIRING_ID_BYTES).as_str())).expect("UTF-8"),
            format!("{CONTEXT_PREFIX}{}", "11".repeat(PAIRING_ID_BYTES))
        );
        assert_ne!(context("aa"), context("bb"));
    }

    #[test]
    fn start_requires_an_open_window_and_counts_the_expiry() {
        let mut window = record();
        let mut rng = PlatformRng::new().expect("entropia");
        let password = password_scalars(window.challenge(), window.salt()).expect("scalari");
        let (share_p, _prover) = pakery_spake2plus::Prover::<Suite>::start(
            &password.w0,
            &password.w1,
            &context(window.pairing_id()),
            ID_PROVER,
            ID_VERIFIER,
            &mut rng,
        )
        .expect("prover di prova");
        let error = start(
            &mut window,
            super::super::TTL_MS,
            CodeChoice::Long,
            &share_p,
        )
        .expect_err("scadenza");
        assert!(matches!(error, CeremonyError::State(PairingError::Expired)));
        assert_eq!(window.state(), State::Expired);

        let mut key = [0x11u8; crate::pairing::PUBLIC_KEY_BYTES];
        key[0] = 0x02;
        let mut proposed = record();
        proposed
            .propose(
                1,
                Proposal {
                    id: "aa".repeat(PAIRING_ID_BYTES),
                    name: "Telefono".to_owned(),
                    fingerprint: hex_lower(&Sha256::digest(key)[..FINGERPRINT_BYTES]),
                    public_key: Some(hex_lower(&key)),
                },
            )
            .expect("proposta");
        let error = start(&mut proposed, 2, CodeChoice::Long, &share_p).expect_err("stato");
        assert!(matches!(
            error,
            CeremonyError::State(PairingError::NotOpen {
                state: State::Proposed
            })
        ));
    }
}
