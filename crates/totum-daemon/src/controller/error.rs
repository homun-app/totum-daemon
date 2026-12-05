//! Errori del client dell'endpoint del controller (M3.2, M3.3; AD-032, AD-033).
//!
//! Ogni variante è una diagnosi redatta: nessuna include byte di un frame o
//! contenuto di un documento. Gli UID sono identificativi di account, non
//! segreti. [`ControllerError::exit`] fissa il codice di uscita della CLI per
//! ogni variante.

use std::error::Error;
use std::fmt;
use std::path::PathBuf;

use totum_contract::{DecodeError, EncodeError, InvalidValue, ValidationError};

use crate::admin::AdminError;
use crate::platform::PlatformError;

/// Guasto della scoperta, della connessione o della conversazione con
/// l'endpoint del controller.
#[derive(Debug)]
pub enum ControllerError {
    /// La radice di stato non si risolve o non si apre in sola lettura.
    Platform(PlatformError),
    /// La radice di stato per account non esiste.
    StateAbsent { root: PathBuf },
    /// L'endpoint del controller non esiste o non è in ascolto: il daemon non
    /// è in esecuzione, oppure `local-test` non è abilitato.
    EndpointAbsent { endpoint: PathBuf },
    /// La connessione è fallita per un motivo diverso dall'assenza.
    Connect { endpoint: PathBuf, detail: String },
    /// Il server appartiene a un account diverso da quello del client.
    ForeignServer { expected: u32, actual: u32 },
    /// Le credenziali del server non sono leggibili.
    PeerUnavailable { detail: String },
    /// Il processo server non è verificabile o non è il daemon atteso
    /// (Windows): SID diverso dal proprio o immagine diversa da
    /// `totum-daemon.exe` accanto a `totum`. È un endpoint non raggiungibile e
    /// non si riprova: la risposta è rifiutata.
    UnverifiedServer { detail: String },
    /// Guasto di cornice o di trasporto del canale condiviso.
    Channel(AdminError),
    /// Il daemon ha chiuso la connessione.
    Closed,
    /// Con la pazienza data, nessun messaggio è arrivato: la connessione è
    /// ancora aperta e nulla è stato consumato.
    Silent,
    /// Il documento ricevuto non è un messaggio valido del contratto.
    Protocol(DecodeError),
    /// Un messaggio ricevuto non è quello che la conversazione ammette.
    Unexpected { detail: String },
    /// Il messaggio da inviare non rispetta il contratto: un argomento fuori
    /// formato, prima di toccare la rete.
    InvalidMessage(ValidationError),
    /// Il messaggio da inviare non è codificabile nel contratto.
    Encode(EncodeError),
    /// Un identificatore o un cursore costruito o ricevuto non ha il formato
    /// del contratto.
    Invalid(InvalidValue),
}

impl fmt::Display for ControllerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Platform(error) => write!(f, "errore della piattaforma: {error}"),
            Self::StateAbsent { root } => write!(
                f,
                "radice di stato assente ({}): il daemon non è in esecuzione",
                root.display()
            ),
            Self::EndpointAbsent { endpoint } => write!(
                f,
                "endpoint del controller assente o non in ascolto ({}): il daemon non è in esecuzione oppure local-test non è abilitato",
                endpoint.display()
            ),
            Self::Connect { endpoint, detail } => write!(
                f,
                "connessione all'endpoint {} fallita: {detail}",
                endpoint.display()
            ),
            Self::ForeignServer { expected, actual } => write!(
                f,
                "il daemon appartiene a un altro account: atteso UID {expected}, osservato {actual}"
            ),
            Self::PeerUnavailable { detail } => {
                write!(f, "credenziali del server non disponibili: {detail}")
            }
            Self::UnverifiedServer { detail } => write!(
                f,
                "processo server dell'endpoint del controller non verificato: {detail}; risposta rifiutata"
            ),
            Self::Channel(error) => write!(
                f,
                "scambio con l'endpoint del controller non riuscito: {error}"
            ),
            Self::Closed => f.write_str("il daemon ha chiuso la connessione del controller"),
            Self::Silent => f.write_str("nessun messaggio dal daemon entro il tempo di attesa"),
            Self::Protocol(error) => write!(f, "messaggio non valido: {error}"),
            Self::Unexpected { detail } => write!(f, "risposta inattesa: {detail}"),
            Self::InvalidMessage(error) => {
                write!(f, "comando non valido per il contratto: {error}")
            }
            Self::Encode(error) => write!(f, "messaggio non codificabile: {error}"),
            Self::Invalid(error) => write!(f, "valore non valido: {error}"),
        }
    }
}

impl Error for ControllerError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Platform(error) => Some(error),
            Self::Channel(error) => Some(error),
            Self::Protocol(error) => Some(error),
            Self::InvalidMessage(error) => Some(error),
            Self::Encode(error) => Some(error),
            Self::Invalid(error) => Some(error),
            _ => None,
        }
    }
}

impl From<PlatformError> for ControllerError {
    fn from(error: PlatformError) -> Self {
        Self::Platform(error)
    }
}

impl From<AdminError> for ControllerError {
    fn from(error: AdminError) -> Self {
        match error {
            AdminError::ForeignServer { expected, actual } => {
                Self::ForeignServer { expected, actual }
            }
            AdminError::PeerUnavailable { detail } => Self::PeerUnavailable { detail },
            // Il processo server non verificato e l'endpoint assente o non
            // connettabile hanno una diagnosi propria anche quando arrivano
            // dal backend della pipe (Windows), con gli stessi codici di uscita
            // del socket.
            AdminError::UnverifiedServer { detail } => Self::UnverifiedServer { detail },
            AdminError::EndpointAbsent { endpoint, .. } => Self::EndpointAbsent { endpoint },
            AdminError::Connect { endpoint, detail } => Self::Connect { endpoint, detail },
            other => Self::Channel(other),
        }
    }
}

impl From<DecodeError> for ControllerError {
    fn from(error: DecodeError) -> Self {
        Self::Protocol(error)
    }
}

impl From<EncodeError> for ControllerError {
    fn from(error: EncodeError) -> Self {
        Self::Encode(error)
    }
}

impl From<InvalidValue> for ControllerError {
    fn from(error: InvalidValue) -> Self {
        Self::Invalid(error)
    }
}

impl From<ValidationError> for ControllerError {
    fn from(error: ValidationError) -> Self {
        Self::InvalidMessage(error)
    }
}

/// Codici di uscita dei comandi del controller (M3.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Exit {
    /// Riuscito.
    Success,
    /// Rifiutato, fallito o negato.
    Refused,
    /// Uso errato, deciso prima di toccare lo stato o la rete.
    Usage,
    /// Daemon non raggiungibile, endpoint assente o `local-test` non
    /// abilitato.
    Unreachable,
    /// Esito sconosciuto.
    Unknown,
}

impl Exit {
    /// Codice numerico del processo.
    pub const fn code(self) -> u8 {
        match self {
            Self::Success => 0,
            Self::Refused => 1,
            Self::Usage => 2,
            Self::Unreachable => 3,
            Self::Unknown => 4,
        }
    }
}

impl ControllerError {
    /// Codice di uscita della CLI per questo errore.
    pub fn exit(&self) -> Exit {
        match self {
            Self::Platform(_)
            | Self::StateAbsent { .. }
            | Self::EndpointAbsent { .. }
            | Self::Connect { .. }
            | Self::Channel(_)
            | Self::Closed
            | Self::Silent
            | Self::Protocol(_)
            | Self::Unexpected { .. } => Exit::Unreachable,
            Self::ForeignServer { .. } | Self::PeerUnavailable { .. } => Exit::Refused,
            // Una discrepanza del processo server è un endpoint non
            // raggiungibile (AD-033): non si riprova e l'uscita è 3.
            Self::UnverifiedServer { .. } => Exit::Unreachable,
            Self::InvalidMessage(_) | Self::Encode(_) | Self::Invalid(_) => Exit::Usage,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_maps_to_one_exit_code_and_a_redacted_diagnosis() {
        let cases: Vec<(ControllerError, Exit)> = vec![
            (
                ControllerError::Platform(crate::platform::PlatformError::UnsupportedPlatform),
                Exit::Unreachable,
            ),
            (
                ControllerError::StateAbsent {
                    root: PathBuf::from("/stato"),
                },
                Exit::Unreachable,
            ),
            (
                ControllerError::EndpointAbsent {
                    endpoint: PathBuf::from("/stato/controller.sock"),
                },
                Exit::Unreachable,
            ),
            (
                ControllerError::Connect {
                    endpoint: PathBuf::from("/stato/controller.sock"),
                    detail: "occupato".to_owned(),
                },
                Exit::Unreachable,
            ),
            (
                ControllerError::ForeignServer {
                    expected: 501,
                    actual: 502,
                },
                Exit::Refused,
            ),
            (
                ControllerError::PeerUnavailable {
                    detail: "non leggibile".to_owned(),
                },
                Exit::Refused,
            ),
            (
                ControllerError::Channel(AdminError::Timeout {
                    limit: std::time::Duration::from_secs(5),
                }),
                Exit::Unreachable,
            ),
            (ControllerError::Closed, Exit::Unreachable),
            (ControllerError::Silent, Exit::Unreachable),
            (
                ControllerError::Protocol(DecodeError::NotAnObject),
                Exit::Unreachable,
            ),
            (
                ControllerError::Unexpected {
                    detail: "type".to_owned(),
                },
                Exit::Unreachable,
            ),
            (
                ControllerError::InvalidMessage(ValidationError::InvalidField {
                    field: "command.reason".to_owned(),
                    reason: "must not be empty".to_owned(),
                }),
                Exit::Usage,
            ),
            (
                ControllerError::Encode(EncodeError::Serialization {
                    reason: "x".to_owned(),
                }),
                Exit::Usage,
            ),
            (
                ControllerError::Invalid(InvalidValue {
                    field: "StreamCursor",
                    reason: "must not be empty",
                }),
                Exit::Usage,
            ),
        ];
        for (error, expected) in &cases {
            assert_eq!(error.exit(), *expected, "{error}");
            let text = error.to_string();
            assert!(!text.is_empty(), "{error:?}");
        }
        assert_eq!(
            cases[2].0.to_string(),
            "endpoint del controller assente o non in ascolto (/stato/controller.sock): il daemon non è in esecuzione oppure local-test non è abilitato"
        );
        assert_eq!(
            cases[4].0.to_string(),
            "il daemon appartiene a un altro account: atteso UID 501, osservato 502"
        );

        // Il canale condiviso consegna i suoi rifiuti dell'account come
        // rifiuti del client, e ogni altro guasto come errore di canale.
        let foreign: ControllerError = AdminError::ForeignServer {
            expected: 1,
            actual: 2,
        }
        .into();
        assert!(matches!(foreign, ControllerError::ForeignServer { .. }));
        let unreadable: ControllerError = AdminError::PeerUnavailable {
            detail: "x".to_owned(),
        }
        .into();
        assert!(matches!(
            unreadable,
            ControllerError::PeerUnavailable { .. }
        ));
        let truncated: ControllerError = AdminError::TruncatedFrame.into();
        assert!(matches!(
            truncated,
            ControllerError::Channel(AdminError::TruncatedFrame)
        ));

        for (exit, code) in [
            (Exit::Success, 0),
            (Exit::Refused, 1),
            (Exit::Usage, 2),
            (Exit::Unreachable, 3),
            (Exit::Unknown, 4),
        ] {
            assert_eq!(exit.code(), code);
        }
    }

    #[test]
    fn an_unverified_server_is_unreachable_and_is_not_a_connection_to_retry() {
        let error = ControllerError::UnverifiedServer {
            detail: "percorso immagine del server C:\\Altro\\falso.exe".to_owned(),
        };
        assert_eq!(error.exit(), Exit::Unreachable, "{error}");
        let text = error.to_string();
        assert!(
            text.starts_with("processo server dell'endpoint del controller non verificato: "),
            "{text}"
        );
        assert!(text.ends_with("; risposta rifiutata"), "{text}");

        // Lo stesso rifiuto, arrivando dal backend della pipe, conserva la
        // diagnosi e l'uscita.
        let from_channel: ControllerError = AdminError::UnverifiedServer {
            detail: "PID del processo server non disponibile".to_owned(),
        }
        .into();
        assert!(matches!(
            from_channel,
            ControllerError::UnverifiedServer { .. }
        ));
        assert_eq!(from_channel.exit(), Exit::Unreachable);
        assert_eq!(
            from_channel.to_string(),
            "processo server dell'endpoint del controller non verificato: PID del processo server non disponibile; risposta rifiutata"
        );

        // L'endpoint assente e la pipe occupata, come li classifica il backend
        // della pipe, sono le diagnosi del client e non errori di canale.
        let absent: ControllerError = AdminError::EndpointAbsent {
            kind: crate::admin::EndpointKind::Controller,
            endpoint: PathBuf::from(r"\\.\pipe\totum-controller-S-1-5-18"),
        }
        .into();
        assert!(matches!(absent, ControllerError::EndpointAbsent { .. }));
        let busy: ControllerError = AdminError::Connect {
            endpoint: PathBuf::from(r"\\.\pipe\totum-controller-S-1-5-18"),
            detail: "tutte le istanze sono occupate".to_owned(),
        }
        .into();
        assert!(matches!(busy, ControllerError::Connect { .. }));
    }
}
