//! Errori tipizzati dei comandi verso la webview.
//!
//! Ogni esito negato di un comando passa da qui: [`DaemonError`] dice da dove
//! viene l'errore e [`CommandError`] è ciò che la webview riceve — una
//! [`ErrorKind`] che l'interfaccia traduce in un'etichetta della propria lingua
//! e un messaggio tecnico che resta un dettaglio. Il rifiuto di una richiesta
//! della finestra di pairing porta anche il suo [`PairingReason`], che è la
//! categoria del rifiuto; l'errore di un passo del collegamento di un agente
//! (DA4b) porta il suo [`Step`]. Nessun comando va in panic: un errore è
//! sempre un valore.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use serde::Serialize;
use totum_contract::surface_a::{
    ControllerErrorCode, PairingError, PairingReason, ProjectErrorCode,
};
use totum_daemon::administration;
use totum_daemon::channel::ChannelError;
use totum_daemon::identity::ResetError;
use totum_daemon::platform::PlatformError;

use super::super::agents::Agent;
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
    /// Il daemon ha rifiutato una richiesta sui progetti consentiti, con il
    /// daemon acceso (N7).
    Project {
        code: ProjectErrorCode,
        detail: String,
    },
    /// Il daemon ha rifiutato una richiesta della finestra di pairing (D12).
    Pairing {
        reason: PairingReason,
        detail: String,
    },
    /// Una risposta valida del canale ma di un tipo che non era atteso.
    UnexpectedReply { found: String },
    /// Un guasto dell'applicazione stessa.
    Internal(String),
    /// La radice di stato non c'è: il daemon non è mai stato avviato su questo
    /// account, e l'applicazione non la crea.
    StateAbsent { path: PathBuf },
    /// Il processo dell'applicazione gira con privilegi elevati: la modifica
    /// dello stato è rifiutata, come dalla CLI.
    Elevated,
    /// Identità e registro non sono inizializzati (D11): la modifica richiede
    /// che il daemon sia partito una volta.
    Uninitialized(String),
    /// La radice, il lock o una protezione sono stati rifiutati dalla
    /// piattaforma.
    Platform(PlatformError),
    /// La configurazione dell'ascolto del canale non è leggibile né scrivibile.
    Channel(ChannelError),
    /// L'azzeramento dell'identità è stato rifiutato o è fallito.
    Reset(ResetError),
    /// La modifica è stata scritta, ma il daemon non è ripartito.
    RestartFailed(String),
    /// La modifica è stata rifiutata e il daemon non è ripartito: l'errore è
    /// quello del rifiuto, col riavvio nel dettaglio.
    Refused { refusal: Box<Self>, restart: String },
    /// Un binario dell'adapter manca nella cartella dell'applicazione (DA4b).
    AgentBinaryMissing { path: PathBuf },
    /// Lo strumento dell'agente non è su questo computer (DA4b).
    AgentNotFound(Agent),
    /// L'agente non ha un adapter su questo sistema (DA4b).
    AgentUnsupported(Agent),
    /// Il percorso del socket degli hook non entra in `sockaddr_un` (DA4b).
    HookSocketPath {
        path: PathBuf,
        bytes: usize,
        limit: usize,
    },
    /// `adapters.json` non è leggibile oppure la voce non è stata accettata
    /// (DA4b).
    Adapters(administration::AdminError),
    /// `projects.json` non è leggibile, la cartella o la voce non è stata
    /// accettata dall'amministrazione dei progetti (N6).
    Projects(administration::AdminError),
    /// La cartella locale del plugin non si è composta (DA4b).
    Marketplace(String),
    /// Un comando `claude plugin` non ha dato l'esito atteso (DA4b).
    Claude(String),
    /// Un passo del collegamento o dello scollegamento non è riuscito: la
    /// categoria è quella del passo, che la webview nomina nella riga.
    FailedStep { step: Step, refusal: Box<Self> },
    /// L'avvio al login (DA5) non è stato letto o cambiato: la categoria dice
    /// se è qualcos'altro a occupare il posto della registrazione di Totum.
    Autostart(crate::autostart::Error),
    /// Il log del daemon non si è potuto leggere, dal canale o dalla radice
    /// (DA6).
    Log(crate::diagnostics::LogReadError),
    /// Il registro dei controller, a daemon fermo, non è leggibile né il
    /// cambiamento è stato accettato (DA6).
    Registry(administration::AdminError),
    /// Un file dell'applicazione non si è potuto togliere durante la
    /// disinstallazione (DA6): il dettaglio è quello dell'errore, senza
    /// percorso.
    Uninstall(String),
}

impl DaemonError {
    /// L'errore con cui l'esito arriva alla webview.
    fn command_error(&self) -> CommandError {
        match self {
            Self::Unsupported => CommandError::new(ErrorKind::Unsupported, String::new()),
            Self::BinaryMissing { path } => {
                CommandError::new(ErrorKind::BinaryMissing, path.display().to_string())
            }
            Self::Admin(error) => {
                let (kind, message) = channel::describe_command(error);
                CommandError::new(kind, message)
            }
            Self::Launch(error) => {
                let (kind, message) = channel::describe_launch(error);
                CommandError::new(kind, message)
            }
            Self::StillRunning { timeout } => {
                CommandError::new(ErrorKind::StillRunning, format!("{} s", timeout.as_secs()))
            }
            Self::Controller { code, detail } => {
                CommandError::new(controller_kind(*code), detail.clone())
            }
            Self::Project { code, detail } => {
                CommandError::new(project_kind(*code), detail.clone())
            }
            Self::Pairing { reason, detail } => CommandError {
                kind: ErrorKind::Pairing,
                message: detail.clone(),
                reason: Some(*reason),
                step: None,
            },
            Self::UnexpectedReply { found } => {
                CommandError::new(ErrorKind::Internal, format!("unexpected reply: {found}"))
            }
            Self::Internal(detail) => CommandError::new(ErrorKind::Internal, detail.clone()),
            Self::StateAbsent { path } => {
                CommandError::new(ErrorKind::StateAbsent, path.display().to_string())
            }
            Self::Elevated => CommandError::new(
                ErrorKind::Elevated,
                PlatformError::ElevatedExecution.to_string(),
            ),
            Self::Uninitialized(detail) => {
                CommandError::new(ErrorKind::NotInitialized, detail.clone())
            }
            Self::Platform(error) => platform_error(error),
            Self::Channel(error) => match error {
                ChannelError::Protection(error) => platform_error(error),
                other => CommandError::new(ErrorKind::ChannelConfig, other.to_string()),
            },
            Self::Reset(error) => CommandError::new(
                if matches!(error, ResetError::NotInitialized) {
                    ErrorKind::NotInitialized
                } else {
                    ErrorKind::ResetFailed
                },
                error.to_string(),
            ),
            Self::RestartFailed(detail) => {
                CommandError::new(ErrorKind::RestartFailed, detail.clone())
            }
            Self::Refused { refusal, restart } => {
                let mut error = refusal.command_error();
                error.message = format!("{}; {restart}", error.message);
                error
            }
            Self::AgentBinaryMissing { path } => {
                CommandError::new(ErrorKind::AgentBinaryMissing, path.display().to_string())
            }
            Self::AgentNotFound(agent) => {
                CommandError::new(ErrorKind::AgentNotFound, agent.tool().to_owned())
            }
            Self::AgentUnsupported(agent) => {
                CommandError::new(ErrorKind::AgentUnsupported, agent.adapter_name().to_owned())
            }
            Self::HookSocketPath { path, bytes, limit } => CommandError::new(
                ErrorKind::HookSocketPath,
                format!("{}: {bytes} bytes, limit {limit}", path.display()),
            ),
            Self::Adapters(error) => match error {
                administration::AdminError::Platform(error) => platform_error(error),
                other => CommandError::new(ErrorKind::AdaptersConfig, other.to_string()),
            },
            Self::Projects(error) => match error {
                administration::AdminError::Platform(error) => platform_error(error),
                other => CommandError::new(ErrorKind::ProjectsConfig, other.to_string()),
            },
            Self::Marketplace(detail) => CommandError::new(ErrorKind::Marketplace, detail.clone()),
            Self::Claude(detail) => CommandError::new(ErrorKind::PluginCommand, detail.clone()),
            Self::FailedStep { step, refusal } => {
                let mut error = refusal.command_error();
                error.step = Some(*step);
                error
            }
            Self::Autostart(error) => CommandError::new(error.kind(), error.to_string()),
            // Il motivo tecnico di un log illeggibile porta il percorso della
            // radice: verso la webview resta la sola categoria.
            Self::Log(_) => CommandError::new(ErrorKind::LogUnavailable, String::new()),
            Self::Registry(error) => match error {
                administration::AdminError::Platform(error) => platform_error(error),
                other => CommandError::new(ErrorKind::Registry, other.to_string()),
            },
            Self::Uninstall(detail) => CommandError::new(ErrorKind::Uninstall, detail.clone()),
        }
    }

    /// La categoria dell'errore, senza comporre il messaggio: è ciò che il
    /// processo ricorda di un avvio fallito (DA6) e ciò che Diagnostics porta
    /// al posto dei dettagli, che nominano percorsi.
    pub(crate) fn kind(&self) -> ErrorKind {
        self.command_error().kind
    }

    /// Un errore interno dell'applicazione, con il suo dettaglio.
    pub fn internal(detail: impl Into<String>) -> Self {
        Self::Internal(detail.into())
    }
}

/// Un rifiuto della piattaforma verso la webview: il lock di un altro processo
/// e l'esecuzione elevata hanno una categoria propria, il resto è la radice
/// che non si può usare.
fn platform_error(error: &PlatformError) -> CommandError {
    use PlatformError::{AlreadyRunning, ElevatedExecution, UnsupportedPlatform};
    let kind = match error {
        AlreadyRunning { .. } => ErrorKind::StateLocked,
        ElevatedExecution => ErrorKind::Elevated,
        UnsupportedPlatform => ErrorKind::Unsupported,
        _ => ErrorKind::Platform,
    };
    CommandError::new(kind, error.to_string())
}

impl From<DaemonError> for CommandError {
    fn from(error: DaemonError) -> Self {
        error.command_error()
    }
}

/// Per lo standard error dell'applicazione: il messaggio tecnico. Un log che
/// non si legge lo dice con il suo motivo, che verso la webview resta una
/// categoria.
impl fmt::Display for DaemonError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Log(error) => write!(formatter, "{error}"),
            other => formatter.write_str(&other.command_error().message),
        }
    }
}

/// Errore di un comando verso la webview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandError {
    pub kind: ErrorKind,
    pub message: String,
    /// Il motivo di un rifiuto della finestra di pairing, soltanto con
    /// [`ErrorKind::Pairing`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<PairingReason>,
    /// Il passo di un collegamento o di uno scollegamento che non è riuscito
    /// (DA4b): quando c'è, la riga dell'agente lo nomina e offre «Try again».
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<Step>,
}

/// Il passo di un collegamento o di uno scollegamento che non è riuscito
/// (DA4b). Un passo fallito lascia gli altri come sono: ripetere l'azione
/// riparte da lì, perché i passi che sono riusciti si ripetono senza effetto.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Step {
    /// La cartella locale del plugin, che l'applicazione compone.
    Marketplace,
    /// I comandi di `claude plugin`.
    Plugin,
    /// La voce in `adapters.json`.
    Adapter,
    /// Il riavvio del daemon dopo la modifica scritta.
    Restart,
}

impl CommandError {
    pub fn new(kind: ErrorKind, message: String) -> Self {
        Self {
            kind,
            message,
            reason: None,
            step: None,
        }
    }

    /// Un errore interno dell'applicazione.
    pub fn internal(detail: impl Into<String>) -> Self {
        Self::new(ErrorKind::Internal, detail.into())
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
        ControllerErrorCode::ConfirmationRequired => ErrorKind::ConfirmationRequired,
    }
}

/// Categoria di un rifiuto tipizzato del daemon sui progetti consentiti
/// (N7): la cartella o l'elenco rifiutati hanno la categoria che la modifica
/// a daemon fermo dà allo stesso rifiuto della libreria — il dettaglio è il
/// testo della libreria —; il resto come per i controller.
fn project_kind(code: ProjectErrorCode) -> ErrorKind {
    match code {
        ProjectErrorCode::ConfirmationRequired
        | ProjectErrorCode::InvalidPayload
        | ProjectErrorCode::Internal => ErrorKind::ProjectsConfig,
        ProjectErrorCode::Unavailable => ErrorKind::Unavailable,
        // L'esito non è noto: va verificato con un nuovo elenco.
        ProjectErrorCode::Timeout => ErrorKind::Timeout,
    }
}

/// Legge una risposta del canale che non è il rifiuto atteso: quella che
/// `take` riconosce, altrimenti un errore interno — una risposta valida ma di
/// un tipo che non era quello della richiesta.
fn unexpected<T>(
    reply: totum_contract::AdminMessage,
    take: impl FnOnce(totum_contract::AdminMessage) -> Option<T>,
) -> Result<T, DaemonError> {
    let found = reply.message_type().wire_name().to_owned();
    take(reply).ok_or(DaemonError::UnexpectedReply { found })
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
        other => unexpected(other, take),
    }
}

/// Legge la risposta a una richiesta della finestra di pairing (D12): un
/// `pairingError` è un rifiuto tipizzato — il motivo arriva alla webview — e
/// la risposta attesa è quella che `take` riconosce.
pub(crate) fn pairing_reply<T>(
    reply: totum_contract::AdminMessage,
    take: impl FnOnce(totum_contract::AdminMessage) -> Option<T>,
) -> Result<T, DaemonError> {
    use totum_contract::AdminMessage;

    match reply {
        AdminMessage::PairingError(PairingError { code, detail }) => Err(DaemonError::Pairing {
            reason: code,
            detail,
        }),
        other => unexpected(other, take),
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

/// Legge la risposta a una richiesta sui progetti consentiti (N7): il
/// rifiuto tipizzato del daemon è un errore, la risposta attesa è quella che
/// `take` riconosce e qualunque altra risposta valida è un errore interno del
/// canale.
pub(crate) fn project_reply<T>(
    reply: totum_contract::AdminMessage,
    take: impl FnOnce(totum_contract::AdminMessage) -> Option<T>,
) -> Result<T, DaemonError> {
    use totum_contract::AdminMessage;

    match reply {
        AdminMessage::ProjectError(error) => Err(DaemonError::Project {
            code: error.code,
            detail: error.detail,
        }),
        other => unexpected(other, take),
    }
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use totum_contract::AdminMessage;
    use totum_contract::surface_a::{
        ControllerError, ControllerErrorCode, ControllerRevoked, PairingDecision, PairingError,
        PairingReason,
    };
    use totum_daemon::admin::AdminError;

    use super::{
        CommandError, DaemonError, ErrorKind, controller_reply, pairing_reply, revoked_view,
    };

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
            log: None,
            build_id: None,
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

    /// N7: un rifiuto sui progetti ha per categoria quella che la modifica a
    /// daemon fermo dà allo stesso rifiuto della libreria, col suo testo.
    #[test]
    fn a_project_refusal_keeps_the_library_category_and_detail() {
        use super::project_reply;
        use crate::daemon::{LocalProjectsView, ProjectChangedView};
        use totum_contract::surface_a::{
            LocalProject, LocalProjectList, ProjectAdded, ProjectError, ProjectErrorCode,
        };

        for (code, kind) in [
            (
                ProjectErrorCode::ConfirmationRequired,
                ErrorKind::ProjectsConfig,
            ),
            (ProjectErrorCode::InvalidPayload, ErrorKind::ProjectsConfig),
            (ProjectErrorCode::Unavailable, ErrorKind::Unavailable),
            (ProjectErrorCode::Timeout, ErrorKind::Timeout),
            (ProjectErrorCode::Internal, ErrorKind::ProjectsConfig),
        ] {
            let reply = AdminMessage::ProjectError(ProjectError {
                code,
                detail: "dettaglio".to_owned(),
            });
            let error = project_reply(reply, |_| Some(())).expect_err("un rifiuto è un errore");
            let error = CommandError::from(error);
            assert_eq!(error.kind, kind, "{code:?}");
            assert_eq!(error.message, "dettaglio");
        }

        let added = AdminMessage::ProjectAdded(ProjectAdded {
            project_id: "prj.0b1c2d3e4f506172".to_owned(),
            changed: true,
            revision: 2,
        });
        let view = project_reply(added, |reply| match reply {
            AdminMessage::ProjectAdded(added) => Some(ProjectChangedView::from(&added)),
            _ => None,
        })
        .expect("esito dell'aggiunta");
        assert!(view.changed);
        assert_eq!(view.revision, 2);

        let list = AdminMessage::LocalProjectList(LocalProjectList {
            revision: 1,
            projects: vec![LocalProject {
                project_id: "prj.5e1d9c4b7a3028f6".to_owned(),
                label: "totum-daemon".to_owned(),
                path: "/Users/x/totum-daemon".to_owned(),
            }],
            truncated: false,
        });
        let view = project_reply(list, |reply| match reply {
            AdminMessage::LocalProjectList(list) => Some(LocalProjectsView::from(&list)),
            _ => None,
        })
        .expect("elenco accettato");
        assert_eq!(view.projects.len(), 1);

        let error = project_reply(
            AdminMessage::ControllerError(ControllerError {
                code: ControllerErrorCode::Internal,
                detail: "x".to_owned(),
            }),
            |reply| match reply {
                AdminMessage::LocalProjectList(_) => Some(()),
                _ => None,
            },
        )
        .expect_err("un controllerError non risponde ai progetti");
        assert!(
            matches!(error, DaemonError::UnexpectedReply { ref found } if found == "controllerError")
        );
    }

    #[test]
    fn a_pairing_refusal_keeps_its_reason_beside_the_error() {
        let reply = AdminMessage::PairingError(PairingError {
            code: PairingReason::AlreadyOpen,
            detail: "una finestra di pairing è già viva".to_owned(),
        });
        let error = pairing_reply(reply, |reply| match reply {
            AdminMessage::PairingOpened(opened) => Some(opened.pairing_id),
            _ => None,
        })
        .expect_err("un rifiuto è un errore");
        assert!(
            matches!(
                &error,
                DaemonError::Pairing {
                    reason: PairingReason::AlreadyOpen,
                    detail
                } if detail == "una finestra di pairing è già viva"
            ),
            "{error:?}"
        );

        // Il rifiuto viaggia verso la webview con la sua categoria: `pairing`,
        // con il motivo accanto, e il dettaglio tecnico del daemon.
        let error = CommandError::from(error);
        assert_eq!(error.kind, ErrorKind::Pairing);
        assert_eq!(error.reason, Some(PairingReason::AlreadyOpen));
        assert_eq!(error.message, "una finestra di pairing è già viva");
        let json = serde_json::to_value(&error).expect("serializzabile");
        assert_eq!(json["kind"], "pairing");
        assert_eq!(json["reason"], "alreadyOpen");
        assert_eq!(json["message"], "una finestra di pairing è già viva");

        // Senza un motivo il campo manca: gli altri errori non cambiano forma.
        let internal = CommandError::internal("boom");
        let json = serde_json::to_value(&internal).expect("serializzabile");
        assert!(json.get("reason").is_none(), "{json}");
    }

    #[test]
    fn a_pairing_decision_is_returned_and_other_replies_are_unexpected() {
        let decision = AdminMessage::PairingDecision(PairingDecision {
            accepted: false,
            reason: Some(PairingReason::LocalConfirmation),
        });
        let (accepted, reason) = pairing_reply(decision, |reply| match reply {
            AdminMessage::PairingDecision(decision) => Some((decision.accepted, decision.reason)),
            _ => None,
        })
        .expect("esito della decisione");
        assert!(!accepted);
        assert_eq!(reason, Some(PairingReason::LocalConfirmation));

        let error = pairing_reply(
            AdminMessage::StatusReport(totum_contract::StatusReport {
                hub_version: "0.1.0".to_owned(),
                identity: totum_contract::IdentityState::NotInitialized,
                hub: None,
                channel: None,
                log: None,
                build_id: None,
            }),
            |reply| match reply {
                AdminMessage::PairingDecision(_) => Some(()),
                _ => None,
            },
        )
        .expect_err("uno statusReport non è una decisione");
        assert!(
            matches!(error, DaemonError::UnexpectedReply { ref found } if found == "statusReport")
        );
    }

    #[test]
    fn a_refusal_of_a_change_with_the_daemon_stopped_keeps_its_category() {
        use totum_daemon::channel::ChannelError;
        use totum_daemon::config::Component;
        use totum_daemon::identity::{IdentityError, ResetError};
        use totum_daemon::journal::JournalError;
        use totum_daemon::platform::PlatformError;

        let lock = || PlatformError::AlreadyRunning {
            path: Path::new("/stato/state.lock").to_path_buf(),
        };

        // Senza radice di stato non c'è nulla da cambiare, e l'applicazione
        // non la crea.
        let absent = CommandError::from(DaemonError::StateAbsent {
            path: Path::new("/stato").to_path_buf(),
        });
        assert_eq!(absent.kind, ErrorKind::StateAbsent);
        assert_eq!(absent.message, "/stato");

        // Come dalla CLI: l'esecuzione elevata è rifiutata.
        let elevated = CommandError::from(DaemonError::Elevated);
        assert_eq!(elevated.kind, ErrorKind::Elevated);
        assert!(elevated.message.contains("elevata"), "{}", elevated.message);
        assert_eq!(
            CommandError::from(DaemonError::Platform(PlatformError::ElevatedExecution)).kind,
            ErrorKind::Elevated
        );

        // Mai inizializzato, prima del daemon.
        let never = CommandError::from(DaemonError::Uninitialized("componente".to_owned()));
        assert_eq!(never.kind, ErrorKind::NotInitialized);
        assert_eq!(never.message, "componente");

        // Il lock di un altro programma ha una categoria propria; il resto è
        // la radice che non si può usare.
        assert_eq!(
            CommandError::from(DaemonError::Platform(lock())).kind,
            ErrorKind::StateLocked
        );
        assert_eq!(
            CommandError::from(DaemonError::Platform(PlatformError::UnsupportedPlatform)).kind,
            ErrorKind::Unsupported
        );
        assert_eq!(
            CommandError::from(DaemonError::Platform(PlatformError::NotADirectory {
                path: Path::new("/stato").to_path_buf()
            }))
            .kind,
            ErrorKind::Platform
        );

        // La configurazione del canale: illeggibile, o con una protezione
        // rifiutata che mantiene la sua categoria.
        let config = CommandError::from(DaemonError::Channel(ChannelError::InvalidDocument {
            detail: "porta".to_owned(),
        }));
        assert_eq!(config.kind, ErrorKind::ChannelConfig);
        assert!(config.message.contains("porta"), "{}", config.message);
        assert_eq!(
            CommandError::from(DaemonError::Channel(ChannelError::Protection(lock()))).kind,
            ErrorKind::StateLocked
        );

        // L'azzeramento: un'identità mai inizializzata è lo stesso stato di
        // prima del daemon, ogni altro rifiuto è l'azzeramento fallito.
        assert_eq!(
            CommandError::from(DaemonError::Reset(ResetError::NotInitialized)).kind,
            ErrorKind::NotInitialized
        );
        for failed in [
            DaemonError::Reset(ResetError::ConfirmationRequired),
            DaemonError::Reset(ResetError::Journal(JournalError::InvalidBatch)),
            DaemonError::Reset(ResetError::Identity(IdentityError::IncoherentState {
                component: Component::Identity,
            })),
        ] {
            let error = CommandError::from(failed);
            assert_eq!(error.kind, ErrorKind::ResetFailed);
            let json = serde_json::to_value(&error).expect("serializzabile");
            assert_eq!(json["kind"], "resetFailed");
        }

        // La modifica scritta e il daemon che non riparte.
        let restart = CommandError::from(DaemonError::RestartFailed("exit code 1".to_owned()));
        assert_eq!(restart.kind, ErrorKind::RestartFailed);
        assert_eq!(restart.message, "exit code 1");
        assert_eq!(
            serde_json::to_value(&restart).expect("serializzabile")["kind"],
            "restartFailed"
        );

        // La modifica rifiutata e il daemon che non riparte: vale il rifiuto,
        // col riavvio nel dettaglio.
        let both = CommandError::from(DaemonError::Refused {
            refusal: Box::new(DaemonError::Uninitialized("mai avviato".to_owned())),
            restart: "pid 7".to_owned(),
        });
        assert_eq!(both.kind, ErrorKind::NotInitialized);
        assert_eq!(both.message, "mai avviato; pid 7");
    }

    #[test]
    fn a_refused_project_keeps_its_category_and_the_platform_its_own() {
        use totum_daemon::administration::AdminError;
        use totum_daemon::journal::JournalError;

        // Un percorso o un documento rifiutato dall'amministrazione dei
        // progetti: la categoria è quella dell'elenco, il dettaglio è il
        // testo della libreria com'è.
        let detail = "il percorso del progetto deve essere assoluto";
        let shown = AdminError::Projects {
            detail: detail.to_owned(),
        }
        .to_string();
        assert_eq!(shown, format!("progetti non validi: {detail}"));
        let refused = CommandError::from(DaemonError::Projects(AdminError::Projects {
            detail: detail.to_owned(),
        }));
        assert_eq!(refused.kind, ErrorKind::ProjectsConfig);
        assert_eq!(refused.message, shown);
        assert_eq!(
            serde_json::to_value(&refused).expect("serializzabile")["kind"],
            "projectsConfig"
        );
        let schema = CommandError::from(DaemonError::Projects(AdminError::UnsupportedSchema {
            file: "projects.json".to_owned(),
            schema_version: 2,
        }));
        assert_eq!(schema.kind, ErrorKind::ProjectsConfig);
        assert!(
            schema.message.contains("projects.json"),
            "{}",
            schema.message
        );
        let journal = CommandError::from(DaemonError::Projects(AdminError::Journal(
            JournalError::InvalidBatch,
        )));
        assert_eq!(journal.kind, ErrorKind::ProjectsConfig);
        // Ciò che è della piattaforma — il lock di un altro programma —
        // mantiene la sua categoria.
        let locked = CommandError::from(DaemonError::Projects(AdminError::Platform(
            totum_daemon::platform::PlatformError::AlreadyRunning {
                path: Path::new("/stato/state.lock").to_path_buf(),
            },
        )));
        assert_eq!(locked.kind, ErrorKind::StateLocked);
    }
}
