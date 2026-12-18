//! Errori tipizzati dei comandi verso la webview.
//!
//! Ogni esito negato di un comando passa da qui: [`DaemonError`] dice da dove
//! viene l'errore e [`CommandError`] è ciò che la webview riceve — una
//! [`ErrorKind`] che l'interfaccia traduce in un'etichetta della propria lingua
//! e un messaggio tecnico che resta un dettaglio. Nessun comando va in panic:
//! un errore è sempre un valore.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use serde::Serialize;
use totum_contract::surface_a::ControllerErrorCode;

use super::channel::{self, AdminError, launch::LaunchError};
use super::view::{ControllerRevokedView, ErrorKind};

/// Errore di un'azione sul daemon, prima di diventare un valore per la
/// webview.
#[derive(Debug)]
pub enum DaemonError {
    /// Il sistema non ha il client del canale amministrativo.
    Unsupported,
    /// Il binario del daemon non è dove l'applicazione lo cercava.
    BinaryMissing { path: PathBuf },
    /// La scoperta o lo scambio con il canale è fallito.
    Admin(AdminError),
    /// L'avvio staccato è stato negato o non ha raggiunto la prontezza.
    Launch(LaunchError),
    /// Il daemon risponde ancora dopo `shutdownAccepted` e la scadenza.
    StillRunning { timeout: Duration },
    /// Il daemon ha rifiutato una richiesta sui controller.
    Controller {
        code: ControllerErrorCode,
        detail: String,
    },
    /// Una risposta valida del canale ma di un tipo che non era atteso.
    UnexpectedReply { found: String },
    /// Un guasto dell'applicazione stessa.
    Internal(String),
}

impl DaemonError {
    /// La categoria e il messaggio con cui l'errore arriva alla webview.
    fn parts(&self) -> (ErrorKind, String) {
        match self {
            Self::Unsupported => (ErrorKind::Unsupported, String::new()),
            Self::BinaryMissing { path } => (ErrorKind::BinaryMissing, path.display().to_string()),
            Self::Admin(error) => channel::describe_command(error),
            Self::Launch(error) => channel::describe_launch(error),
            Self::StillRunning { timeout } => {
                (ErrorKind::StillRunning, format!("{} s", timeout.as_secs()))
            }
            Self::Controller { code, detail } => (controller_kind(*code), detail.clone()),
            Self::UnexpectedReply { found } => {
                (ErrorKind::Internal, format!("unexpected reply: {found}"))
            }
            Self::Internal(detail) => (ErrorKind::Internal, detail.clone()),
        }
    }

    /// Un errore interno dell'applicazione, con il suo dettaglio.
    pub fn internal(detail: impl Into<String>) -> Self {
        Self::Internal(detail.into())
    }
}

impl From<DaemonError> for CommandError {
    fn from(error: DaemonError) -> Self {
        let (kind, message) = error.parts();
        Self { kind, message }
    }
}

/// Per lo standard error dell'applicazione: il messaggio tecnico.
impl fmt::Display for DaemonError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.parts().1)
    }
}

/// Errore di un comando verso la webview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandError {
    pub kind: ErrorKind,
    pub message: String,
}

impl CommandError {
    /// Un errore interno dell'applicazione.
    pub fn internal(detail: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Internal,
            message: detail.into(),
        }
    }
}

/// Categoria di un rifiuto tipizzato del daemon.
fn controller_kind(code: ControllerErrorCode) -> ErrorKind {
    match code {
        ControllerErrorCode::UnknownController => ErrorKind::UnknownController,
        ControllerErrorCode::Unsupported => ErrorKind::UnsupportedController,
        ControllerErrorCode::Unavailable => ErrorKind::Unavailable,
        // L'esito non è noto: va verificato con un nuovo elenco.
        ControllerErrorCode::Timeout => ErrorKind::Timeout,
        ControllerErrorCode::Internal => ErrorKind::Internal,
    }
}

/// Legge la risposta a una richiesta sui controller: il rifiuto tipizzato del
/// daemon è un errore, la risposta attesa è quella che `take` riconosce e
/// qualunque altra risposta valida è un errore interno del canale.
pub(crate) fn controller_reply<T>(
    reply: totum_contract::AdminMessage,
    take: impl FnOnce(totum_contract::AdminMessage) -> Option<T>,
) -> Result<T, DaemonError> {
    use totum_contract::AdminMessage;

    match reply {
        AdminMessage::ControllerError(error) => Err(DaemonError::Controller {
            code: error.code,
            detail: error.detail,
        }),
        other => {
            let found = other.message_type().wire_name().to_owned();
            take(other).ok_or(DaemonError::UnexpectedReply { found })
        }
    }
}

/// Legge l'esito di una revoca dalla risposta del canale.
pub fn revoked_view(
    reply: totum_contract::AdminMessage,
) -> Result<ControllerRevokedView, DaemonError> {
    controller_reply(reply, |reply| match reply {
        totum_contract::AdminMessage::ControllerRevoked(revoked) => Some(ControllerRevokedView {
            controller_id: revoked.controller_id,
            changed: revoked.changed,
            grant_revision: revoked.grant_revision,
        }),
        _ => None,
    })
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use totum_contract::AdminMessage;
    use totum_contract::surface_a::{ControllerError, ControllerErrorCode, ControllerRevoked};
    use totum_daemon::admin::AdminError;

    use super::{CommandError, DaemonError, ErrorKind, controller_reply, revoked_view};

    fn absent(endpoint: &str) -> AdminError {
        AdminError::EndpointAbsent {
            kind: totum_daemon::admin::EndpointKind::Admin,
            endpoint: Path::new(endpoint).to_path_buf(),
        }
    }

    #[test]
    fn every_client_error_takes_its_kind() {
        let cases: Vec<(AdminError, ErrorKind)> = vec![
            (
                AdminError::StateAbsent {
                    root: Path::new("/stato").to_path_buf(),
                },
                ErrorKind::StateAbsent,
            ),
            (
                AdminError::ForeignServer {
                    expected: 501,
                    actual: 0,
                },
                ErrorKind::ForeignServer,
            ),
            (
                AdminError::UnverifiedServer {
                    detail: "percorso".to_owned(),
                },
                ErrorKind::ForeignServer,
            ),
            (
                AdminError::IncompatibleVersion {
                    detail: "2.0".to_owned(),
                },
                ErrorKind::InvalidResponse,
            ),
            (
                AdminError::UnexpectedResponse {
                    detail: "tipo".to_owned(),
                },
                ErrorKind::InvalidResponse,
            ),
            (AdminError::CorrelationMismatch, ErrorKind::InvalidResponse),
            (AdminError::EmptyFrame, ErrorKind::InvalidResponse),
            (
                AdminError::OversizedFrame {
                    found: 70_000,
                    limit: 65_536,
                },
                ErrorKind::InvalidResponse,
            ),
            (AdminError::TruncatedFrame, ErrorKind::InvalidResponse),
            (
                AdminError::Timeout {
                    limit: Duration::from_secs(5),
                },
                ErrorKind::Timeout,
            ),
            (
                AdminError::Connect {
                    endpoint: Path::new("/s").to_path_buf(),
                    detail: "rifiutato".to_owned(),
                },
                ErrorKind::Transport,
            ),
            (
                AdminError::Transport {
                    detail: "io".to_owned(),
                },
                ErrorKind::Transport,
            ),
            (
                AdminError::PeerUnavailable {
                    detail: "uid".to_owned(),
                },
                ErrorKind::Transport,
            ),
            (
                AdminError::PathTooLong {
                    endpoint: Path::new("/lungo").to_path_buf(),
                    bytes: 200,
                    limit: 103,
                },
                ErrorKind::Platform,
            ),
            (
                AdminError::Platform(totum_daemon::platform::PlatformError::MissingEnvironment {
                    variable: "HOME",
                }),
                ErrorKind::Platform,
            ),
        ];
        for (error, kind) in &cases {
            assert_eq!(super::super::channel::kind_of(error), *kind, "{error:?}");
            assert_eq!(
                super::super::channel::describe(error),
                (*kind, error.to_string()),
                "{error:?}"
            );
        }
    }

    #[test]
    fn an_absent_daemon_is_not_a_channel_fault_for_a_command() {
        let state = DaemonError::Admin(AdminError::StateAbsent {
            root: Path::new("/stato").to_path_buf(),
        });
        let endpoint = DaemonError::Admin(absent("/stato/admin.sock"));
        assert_eq!(CommandError::from(state).kind, ErrorKind::NotRunning);
        assert_eq!(CommandError::from(endpoint).kind, ErrorKind::NotRunning);
        // Per l'osservazione l'assenza dell'endpoint è un daemon fermo.
        assert!(super::super::channel::absent(&absent("/s")));
    }

    #[test]
    fn the_other_errors_carry_their_detail() {
        let missing = CommandError::from(DaemonError::BinaryMissing {
            path: Path::new("/app/totum-daemon").to_path_buf(),
        });
        assert_eq!(missing.kind, ErrorKind::BinaryMissing);
        assert_eq!(missing.message, "/app/totum-daemon");

        let running = CommandError::from(DaemonError::StillRunning {
            timeout: Duration::from_secs(15),
        });
        assert_eq!(running.kind, ErrorKind::StillRunning);
        assert_eq!(running.message, "15 s");

        let internal = CommandError::from(DaemonError::internal("boom"));
        assert_eq!(internal.kind, ErrorKind::Internal);
        assert_eq!(internal.message, "boom");

        let unexpected = CommandError::from(DaemonError::UnexpectedReply {
            found: "statusReport".to_owned(),
        });
        assert_eq!(unexpected.kind, ErrorKind::Internal);
        assert!(unexpected.message.contains("statusReport"));

        assert_eq!(
            CommandError::from(DaemonError::Unsupported).kind,
            ErrorKind::Unsupported
        );
        let json = serde_json::to_value(&missing).expect("serializzabile");
        assert_eq!(json["kind"], "binaryMissing");
        assert_eq!(json["message"], "/app/totum-daemon");
    }

    #[test]
    fn a_controller_refusal_keeps_its_code_as_kind() {
        for (code, kind) in [
            (
                ControllerErrorCode::UnknownController,
                ErrorKind::UnknownController,
            ),
            (
                ControllerErrorCode::Unsupported,
                ErrorKind::UnsupportedController,
            ),
            (ControllerErrorCode::Unavailable, ErrorKind::Unavailable),
            (ControllerErrorCode::Timeout, ErrorKind::Timeout),
            (ControllerErrorCode::Internal, ErrorKind::Internal),
        ] {
            let reply = AdminMessage::ControllerError(ControllerError {
                code,
                detail: "dettaglio".to_owned(),
            });
            let error = revoked_view(reply).expect_err("un rifiuto è un errore");
            let error = CommandError::from(error);
            assert_eq!(error.kind, kind, "{code:?}");
            assert_eq!(error.message, "dettaglio");
        }
    }

    #[test]
    fn a_revocation_reply_becomes_its_view_and_other_replies_are_unexpected() {
        let reply = AdminMessage::ControllerRevoked(ControllerRevoked {
            controller_id: "abc".to_owned(),
            changed: false,
            grant_revision: 0,
        });
        let view = revoked_view(reply).expect("esito di revoca");
        assert_eq!(view.controller_id, "abc");
        assert!(!view.changed);

        let error = revoked_view(AdminMessage::StatusReport(totum_contract::StatusReport {
            hub_version: "0.1.0".to_owned(),
            identity: totum_contract::IdentityState::NotInitialized,
            hub: None,
            channel: None,
        }))
        .expect_err("uno statusReport non è una revoca");
        assert!(
            matches!(error, DaemonError::UnexpectedReply { ref found } if found == "statusReport")
        );

        let list = AdminMessage::ControllerList(totum_contract::ControllerList {
            grant_revision: 0,
            controllers: Vec::new(),
            truncated: false,
        });
        assert_eq!(
            controller_reply(list, |reply| match reply {
                AdminMessage::ControllerList(list) => Some(list.controllers.len()),
                _ => None,
            })
            .expect("elenco accettato"),
            0
        );
    }
}
