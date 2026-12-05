//! Errori del canale amministrativo locale.
//!
//! Ogni variante è una diagnosi redatta: nessuna include byte di un frame o
//! contenuto di un documento. Gli UID sono identificativi di account, non
//! segreti.

use std::error::Error;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use totum_contract::{DecodeError, EncodeError};

use crate::platform::PlatformError;

use super::EndpointKind;

/// Guasto della scoperta, della connessione o dello scambio locale.
///
/// Le varianti che riguardano la creazione o l'assenza di un endpoint portano
/// la sua [`EndpointKind`], da cui dipende l'etichetta della diagnosi.
#[derive(Debug)]
pub enum AdminError {
    /// La radice di stato per account non esiste.
    StateAbsent { root: PathBuf },
    /// L'endpoint non esiste o non è in ascolto.
    EndpointAbsent {
        kind: EndpointKind,
        endpoint: PathBuf,
    },
    /// Il percorso dell'endpoint supera il limite di `sun_path`.
    PathTooLong {
        endpoint: PathBuf,
        bytes: usize,
        limit: usize,
    },
    /// Il nome della pipe supera il limite del sistema.
    NameTooLong {
        name: String,
        characters: usize,
        limit: usize,
    },
    /// Il SID da cui deriva il nome della pipe non è una stringa SID valida.
    InvalidSid { detail: String },
    /// Il nome della pipe è già occupato: nessuna rimozione e nessun avvio.
    PipeOccupied { endpoint: PathBuf },
    /// La pipe non è stata creata.
    PipeCreate { endpoint: PathBuf, detail: String },
    /// La voce presente non è un socket proprio con protezioni attese.
    UnexpectedEndpoint {
        kind: EndpointKind,
        endpoint: PathBuf,
        detail: String,
    },
    /// Il socket è stato creato ma la protezione non è stata confermata.
    InsecureEndpoint { endpoint: PathBuf, detail: String },
    /// Un altro processo è in ascolto: nessuna rimozione e nessun avvio.
    ServerAlreadyListening { endpoint: PathBuf },
    /// L'endpoint residuo non è decidibile senza un rischio.
    AmbiguousEndpoint { endpoint: PathBuf, detail: String },
    /// Manca un'evidenza valida della creazione del socket da parte di Totum.
    UnprovenEndpoint {
        kind: EndpointKind,
        endpoint: PathBuf,
        detail: String,
    },
    /// L'evidenza non coincide con l'identità della voce presente.
    EvidenceMismatch {
        kind: EndpointKind,
        endpoint: PathBuf,
        detail: String,
    },
    /// Il nome dell'evidenza è occupato da un oggetto non riconosciuto.
    UnexpectedEvidence {
        kind: EndpointKind,
        path: PathBuf,
        detail: String,
    },
    /// L'evidenza non è stata persistita dopo la creazione del socket.
    EvidenceWrite {
        kind: EndpointKind,
        endpoint: PathBuf,
        detail: String,
    },
    /// La connessione è fallita per un motivo diverso dall'assenza.
    Connect { endpoint: PathBuf, detail: String },
    /// Le credenziali del peer non sono leggibili.
    PeerUnavailable { detail: String },
    /// Il client appartiene a un account diverso da quello del daemon.
    ForeignClient { expected: u32, actual: u32 },
    /// Il client appartiene a un account diverso da quello del daemon (Windows).
    ForeignClientSid {
        expected: String,
        actual: Option<String>,
    },
    /// La revoca dell'impersonazione del client è fallita (Windows): il thread
    /// è rimasto nel contesto del client, la connessione è chiusa e l'istanza
    /// ritirata.
    ImpersonationKept { detail: String },
    /// Il server appartiene a un account diverso da quello del client.
    ForeignServer { expected: u32, actual: u32 },
    /// Il processo server non è verificabile o non è il daemon atteso (Windows).
    UnverifiedServer { detail: String },
    /// Lo scambio non si è concluso entro il limite complessivo.
    Timeout { limit: Duration },
    /// Frame con lunghezza zero.
    EmptyFrame,
    /// Frame oltre il limite del contratto.
    OversizedFrame { found: usize, limit: usize },
    /// Frame troncato o connessione chiusa a metà.
    TruncatedFrame,
    /// Errore di I/O dello scambio locale, redatto.
    Transport { detail: String },
    /// Il documento non è un messaggio valido del contratto.
    Protocol(DecodeError),
    /// La versione della superficie non è compatibile.
    IncompatibleVersion { detail: String },
    /// La risposta non è quella attesa.
    UnexpectedResponse { detail: String },
    /// La correlazione della risposta è assente o diversa.
    CorrelationMismatch,
    /// Il messaggio di risposta non è codificabile.
    Encode(EncodeError),
    /// Un thread di servizio non è stato creato.
    ThreadUnavailable { detail: String },
    /// Errore delle primitive di piattaforma.
    Platform(PlatformError),
}

impl fmt::Display for AdminError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StateAbsent { root } => write!(
                f,
                "radice di stato assente ({}): il daemon non è in esecuzione",
                root.display()
            ),
            Self::EndpointAbsent { kind, endpoint } => write!(
                f,
                "endpoint {} assente o non in ascolto ({}): il daemon non è in esecuzione",
                kind.label(),
                endpoint.display()
            ),
            Self::PathTooLong {
                endpoint,
                bytes,
                limit,
            } => write!(
                f,
                "percorso dell'endpoint troppo lungo per il sistema: {bytes} byte, limite {limit} ({})",
                endpoint.display()
            ),
            Self::NameTooLong {
                name,
                characters,
                limit,
            } => write!(
                f,
                "nome della pipe troppo lungo: {characters} caratteri, limite {limit} ({name})"
            ),
            Self::InvalidSid { detail } => {
                write!(f, "SID non valido per il nome della pipe: {detail}")
            }
            Self::PipeOccupied { endpoint } => write!(
                f,
                "il nome della pipe {} è già occupato: avvio rifiutato senza rimozione",
                endpoint.display()
            ),
            Self::PipeCreate { endpoint, detail } => write!(
                f,
                "creazione della pipe {} fallita: {detail}",
                endpoint.display()
            ),
            Self::UnexpectedEndpoint {
                kind,
                endpoint,
                detail,
            } => write!(
                f,
                "endpoint {} inatteso ({}): {detail}; nessuna rimozione",
                kind.label(),
                endpoint.display()
            ),
            Self::InsecureEndpoint { endpoint, detail } => write!(
                f,
                "protezione dell'endpoint non confermata ({}): {detail}",
                endpoint.display()
            ),
            Self::ServerAlreadyListening { endpoint } => write!(
                f,
                "un altro processo è in ascolto sull'endpoint {}: avvio rifiutato senza rimozione",
                endpoint.display()
            ),
            Self::AmbiguousEndpoint { endpoint, detail } => write!(
                f,
                "endpoint esistente non recuperabile con certezza ({}): {detail}; nessuna rimozione",
                endpoint.display()
            ),
            Self::UnprovenEndpoint {
                kind,
                endpoint,
                detail,
            } => write!(
                f,
                "endpoint {} di provenienza ignota ({}): {detail}; nessuna rimozione",
                kind.label(),
                endpoint.display()
            ),
            Self::EvidenceMismatch {
                kind,
                endpoint,
                detail,
            } => write!(
                f,
                "identità dell'endpoint {} discordante dall'evidenza ({}): {detail}; nessuna rimozione",
                kind.label(),
                endpoint.display()
            ),
            Self::UnexpectedEvidence { kind, path, detail } => write!(
                f,
                "evidenza dell'endpoint {} inattesa ({}): {detail}; nessuna rimozione",
                kind.label(),
                path.display()
            ),
            Self::EvidenceWrite {
                kind,
                endpoint,
                detail,
            } => write!(
                f,
                "evidenza dell'endpoint {} non persistita ({}): {detail}; l'endpoint resta e non viene rimosso",
                kind.label(),
                endpoint.display()
            ),
            Self::Connect { endpoint, detail } => write!(
                f,
                "connessione all'endpoint {} fallita: {detail}",
                endpoint.display()
            ),
            Self::PeerUnavailable { detail } => {
                write!(f, "credenziali del peer non disponibili: {detail}")
            }
            Self::ForeignClient { expected, actual } => write!(
                f,
                "client di un altro account rifiutato: atteso UID {expected}, osservato {actual}"
            ),
            Self::ForeignClientSid { expected, actual } => write!(
                f,
                "client di un altro account rifiutato: atteso SID {expected}, osservato {}",
                actual.as_deref().unwrap_or("non leggibile")
            ),
            Self::ImpersonationKept { detail } => write!(
                f,
                "revoca dell'impersonazione del client fallita: {detail}; la connessione è chiusa e l'istanza ritirata"
            ),
            Self::ForeignServer { expected, actual } => write!(
                f,
                "il daemon appartiene a un altro account: atteso UID {expected}, osservato {actual}"
            ),
            Self::UnverifiedServer { detail } => write!(
                f,
                "processo server non verificato: {detail}; risposta rifiutata"
            ),
            Self::Timeout { limit } => write!(
                f,
                "scambio con il daemon non completato entro {} secondi",
                limit.as_secs()
            ),
            Self::EmptyFrame => write!(f, "frame di lunghezza zero rifiutato"),
            Self::OversizedFrame { found, limit } => write!(
                f,
                "frame di {found} byte oltre il limite di {limit} byte: nessuna allocazione"
            ),
            Self::TruncatedFrame => {
                write!(
                    f,
                    "frame troncato o connessione chiusa prima della risposta"
                )
            }
            Self::Transport { detail } => write!(f, "errore di trasporto locale: {detail}"),
            Self::Protocol(error) => write!(f, "messaggio non valido: {error}"),
            Self::IncompatibleVersion { detail } => {
                write!(f, "versione del protocollo incompatibile: {detail}")
            }
            Self::UnexpectedResponse { detail } => write!(f, "risposta inattesa: {detail}"),
            Self::CorrelationMismatch => {
                write!(f, "correlazione della risposta assente o diversa")
            }
            Self::Encode(error) => write!(f, "messaggio non codificabile: {error}"),
            Self::ThreadUnavailable { detail } => {
                write!(f, "thread di servizio non disponibile: {detail}")
            }
            Self::Platform(error) => write!(f, "errore della piattaforma: {error}"),
        }
    }
}

impl Error for AdminError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Platform(error) => Some(error),
            _ => None,
        }
    }
}
