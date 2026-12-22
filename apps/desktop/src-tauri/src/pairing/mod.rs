//! La finestra di pairing del daemon (D12 P6, P7) dall'applicazione (DA3).
//!
//! Il processo Rust apre la finestra sul daemon con i messaggi della superficie
//! A — `openPairing`, `pairingStatus`, `pairingConfirm` — attraverso
//! `admin::pairing_exchange`, disegna il QR e segue la finestra con un thread
//! finché l'applicazione la mostra. La webview riceve soltanto le viste: l'URI
//! del QR, l'unico canale che porta il codice lungo, non la raggiunge mai.
//!
//! - `qr`: l'URI come SVG e la porta del canale letta dal QR;
//! - `view`: la vista verso la webview e il `Tracker` che segue la finestra;
//! - `watch`: il thread di osservazione e l'evento `pairing-status`;
//! - `window`: la finestra `pairing` dell'applicazione.
//!
//! Chiudere la finestra dell'applicazione durante l'ascolto la lascia vivere
//! fino alla scadenza; durante la conferma equivale a «Decline».
//!
//! Da AD-070 una finestra aperta non blocca mai: `openPairing` su una finestra
//! in ascolto restituisce la stessa — stesso codice —, e su una che aspetta la
//! conferma o è in commit rifiuta con `alreadyOpen`; allora [`Watcher::open`]
//! riprende quella che questa applicazione segue, e [`Watcher::replace`]
//! annulla dal computer — `cancelPairing`, che in attesa della conferma vale
//! «Decline» — la finestra orfana e apre una finestra nuova. Da AD-071 la
//! conferma porta i permessi con cui l'associazione nasce
//! ([`crate::permissions`]).

pub mod qr;
pub(crate) mod view;
mod watch;
pub mod window;

use std::fmt;

use serde::Serialize;
use totum_contract::surface_a::{
    CancelPairing, PairingDecision, PairingOpened, PairingPhase, PairingReason, PairingStatusReport,
};
use totum_contract::{AdminMessage, OpenPairing, PairingConfirm, PairingStatus};

use crate::daemon::DaemonError;
use crate::daemon::channel;
use crate::daemon::error::pairing_reply;
use crate::permissions::PermissionChoice;

pub use view::PairingView;
pub(crate) use view::grouped;
pub use watch::Watcher;
pub use window::LABEL;

/// La finestra appena aperta, come la riceve la webview: senza l'URI e senza
/// gli indirizzi del percorso manuale.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingOpenedView {
    pub pairing_id: String,
    /// Il QR come documento SVG: è tutto ciò che la webview ha dell'URI.
    pub qr_svg: String,
    /// Codice breve di sei cifre, senza spazi.
    pub short_code: String,
    /// Scadenza della finestra in millisecondi dall'epoca Unix.
    pub expires_at_ms: u64,
    /// Porta del canale TLS dichiarata dal QR; `None` con il canale spento.
    pub channel_port: Option<u16>,
}

impl PairingOpenedView {
    pub fn new(opened: &PairingOpened, qr_svg: String) -> Self {
        Self {
            pairing_id: opened.pairing_id.clone(),
            qr_svg,
            short_code: opened.short_code.clone(),
            expires_at_ms: opened.expires_at_ms,
            channel_port: qr::channel_port(&opened.qr),
        }
    }
}

/// L'esito di una decisione locale, com'è nel contratto.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingDecisionView {
    pub accepted: bool,
    /// Il motivo, soltanto per un rifiuto.
    pub reason: Option<PairingReason>,
}

impl From<&PairingDecision> for PairingDecisionView {
    fn from(decision: &PairingDecision) -> Self {
        Self {
            accepted: decision.accepted,
            reason: decision.reason,
        }
    }
}

/// Perché un'osservazione della finestra non ha avuto un rapporto.
#[derive(Debug)]
pub enum PollError {
    /// Il canale non ha concluso lo scambio.
    Admin(channel::AdminError),
    /// Il daemon ha risposto con un `pairingError`: il servizio non serve la
    /// finestra.
    Refused {
        reason: PairingReason,
        detail: String,
    },
    /// Una risposta valida ma di un tipo inatteso, oppure un guasto interno.
    Unexpected { found: String },
}

impl PollError {
    /// Il daemon non risponde più: la finestra osservata non esiste più.
    pub fn daemon_gone(&self) -> bool {
        match self {
            Self::Admin(error) => channel::absent(error),
            Self::Refused { .. } => true,
            Self::Unexpected { .. } => false,
        }
    }
}

impl From<channel::AdminError> for PollError {
    fn from(error: channel::AdminError) -> Self {
        Self::Admin(error)
    }
}

impl fmt::Display for PollError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Admin(error) => write!(formatter, "{error}"),
            Self::Refused { reason, detail } => {
                write!(formatter, "pairingStatus rifiutato ({reason:?}): {detail}")
            }
            Self::Unexpected { found } => {
                write!(formatter, "risposta inattesa per pairingStatus: {found}")
            }
        }
    }
}

impl From<PollError> for DaemonError {
    fn from(error: PollError) -> Self {
        match error {
            PollError::Admin(error) => Self::Admin(error),
            PollError::Refused { reason, detail } => Self::Pairing { reason, detail },
            PollError::Unexpected { found } => Self::UnexpectedReply { found },
        }
    }
}

impl From<DaemonError> for PollError {
    fn from(error: DaemonError) -> Self {
        match error {
            DaemonError::Admin(error) => Self::Admin(error),
            DaemonError::Pairing { reason, detail } => Self::Refused { reason, detail },
            other => Self::Unexpected {
                found: other.to_string(),
            },
        }
    }
}

/// Apre la finestra di pairing sul daemon in esecuzione.
pub fn open() -> Result<PairingOpened, DaemonError> {
    let reply = channel::pairing_exchange(AdminMessage::OpenPairing(OpenPairing {}))
        .map_err(DaemonError::Admin)?;
    pairing_reply(reply, |reply| match reply {
        AdminMessage::PairingOpened(opened) => Some(opened),
        _ => None,
    })
}

/// Consegna la decisione locale sulla finestra indicata, coi permessi con cui
/// l'associazione nasce (AD-071): un'accettazione porta i grant della scelta,
/// un rifiuto non ne porta — la scelta è ignorata.
pub fn confirm(
    pairing_id: &str,
    accepted: bool,
    choice: PermissionChoice,
) -> Result<PairingDecisionView, DaemonError> {
    let reply = channel::pairing_exchange(AdminMessage::PairingConfirm(PairingConfirm {
        pairing_id: pairing_id.to_owned(),
        accepted,
        grants: accepted.then(|| choice.grants()),
    }))
    .map_err(DaemonError::Admin)?;
    pairing_reply(reply, |reply| match reply {
        AdminMessage::PairingDecision(decision) => Some(PairingDecisionView::from(&decision)),
        _ => None,
    })
}

/// Legge la risposta a `pairingStatus`.
pub fn status_reply(reply: AdminMessage) -> Result<PairingStatusReport, PollError> {
    pairing_reply(reply, |reply| match reply {
        AdminMessage::PairingStatusReport(report) => Some(report),
        _ => None,
    })
    .map_err(PollError::from)
}

/// Lo stato corrente della finestra, per il thread di osservazione.
pub fn status() -> Result<PairingStatusReport, PollError> {
    status_reply(
        channel::pairing_exchange(AdminMessage::PairingStatus(PairingStatus {}))
            .map_err(PollError::from)?,
    )
}

/// Vero se un rapporto dichiara una finestra viva: in ascolto, in attesa della
/// conferma o in commit. È ciò che l'identificativo di build (AD-072) guarda
/// prima di fermare il daemon: una cerimonia in corso non si interrompe.
pub fn window_alive(report: &PairingStatusReport) -> bool {
    matches!(
        report.phase,
        PairingPhase::Listening | PairingPhase::AwaitingConfirmation | PairingPhase::Committing
    )
}

/// Annulla dal computer la finestra corrente (AD-070, `cancelPairing`) e
/// restituisce il rapporto dopo l'annullamento: in ascolto chiude le porte e
/// annulla il record, in attesa della conferma vale «Decline» e il telefono
/// riceve `cancelled`, in commit non può nulla.
pub fn cancel() -> Result<PairingStatusReport, PollError> {
    status_reply(
        channel::pairing_exchange(AdminMessage::CancelPairing(CancelPairing {}))
            .map_err(PollError::from)?,
    )
}

/// Rifiuta l'associazione in attesa, come fa «Decline»: serve a chiudere la
/// finestra dell'applicazione mentre un telefono aspetta. È un tentativo senza
/// chiamante — la finestra è già chiusa — quindi l'esito va soltanto sullo
/// standard error.
pub fn decline(pairing_id: &str) {
    match confirm(pairing_id, false, PermissionChoice::NONE) {
        Ok(decision) if decision.accepted => {
            eprintln!("totum-desktop: il rifiuto di {pairing_id} è stato accettato");
        }
        Ok(_) => {}
        Err(error) => eprintln!("totum-desktop: rifiuto di {pairing_id} non consegnato: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use totum_contract::surface_a::{
        PairingError, PairingOpened, PairingPhase, PairingReason, PairingStatusReport,
    };
    use totum_daemon::admin::AdminError;

    use super::{
        AdminMessage, PairingDecisionView, PairingOpenedView, PollError, qr, status_reply,
    };
    use crate::daemon::DaemonError;

    fn opened(qr_uri: &str) -> PairingOpened {
        PairingOpened {
            pairing_id: "0f1e2d3c4b5a69788796a5b4c3d2e1f0".to_owned(),
            qr: qr_uri.to_owned(),
            manual: vec!["192.0.2.10:5000".to_owned()],
            short_code: "482913".to_owned(),
            expires_at_ms: 1_765_450_000_000,
        }
    }

    #[test]
    fn an_opened_window_becomes_the_view_without_its_uri() {
        let uri = "totum://pair/1?id=0f1e2d3c4b5a69788796a5b4c3d2e1f0&code=00&salt=11&exp=1765450000000&pin=22&name=Studio&tls=7777&addr=192.0.2.10%3A5000";
        let view = PairingOpenedView::new(&opened(uri), qr::svg(uri).expect("SVG"));
        assert_eq!(view.pairing_id, "0f1e2d3c4b5a69788796a5b4c3d2e1f0");
        assert_eq!(view.short_code, "482913");
        assert_eq!(view.expires_at_ms, 1_765_450_000_000);
        assert_eq!(view.channel_port, Some(7777));
        assert!(view.qr_svg.starts_with("<svg"));
        // Né l'URI, né gli indirizzi del percorso manuale attraversano il confine.
        assert!(!view.qr_svg.contains("totum://"));
        let json = serde_json::to_value(&view).expect("serializzabile");
        assert_eq!(json["pairingId"], "0f1e2d3c4b5a69788796a5b4c3d2e1f0");
        assert_eq!(json["qrSvg"], view.qr_svg);
        assert_eq!(json["shortCode"], "482913");
        assert_eq!(json["expiresAtMs"], 1_765_450_000_000_u64);
        assert_eq!(json["channelPort"], 7777);
        assert_eq!(json.as_object().map(|object| object.len()), Some(5));

        // Senza canale la porta manca.
        let quiet = "totum://pair/1?id=0f1e2d3c4b5a69788796a5b4c3d2e1f0&addr=127.0.0.1%3A5000";
        let view = PairingOpenedView::new(&opened(quiet), String::new());
        assert_eq!(view.channel_port, None);
        assert_eq!(
            serde_json::to_value(&view).expect("serializzabile")["channelPort"],
            serde_json::Value::Null
        );
    }

    #[test]
    fn a_poll_error_knows_whether_the_daemon_is_gone() {
        let absent = PollError::Admin(AdminError::EndpointAbsent {
            kind: totum_daemon::admin::EndpointKind::Admin,
            endpoint: Path::new("/stato/admin.sock").to_path_buf(),
        });
        assert!(absent.daemon_gone());
        let refused = PollError::from(DaemonError::Pairing {
            reason: PairingReason::Unavailable,
            detail: "servizio non disponibile".to_owned(),
        });
        assert!(refused.daemon_gone());
        let timeout = PollError::Admin(AdminError::Timeout {
            limit: std::time::Duration::from_secs(5),
        });
        assert!(!timeout.daemon_gone(), "un timeout può essere passeggero");
        let unexpected = PollError::from(DaemonError::UnexpectedReply {
            found: "statusReport".to_owned(),
        });
        assert!(!unexpected.daemon_gone());
        assert_eq!(
            refused.to_string(),
            "pairingStatus rifiutato (Unavailable): servizio non disponibile"
        );
        assert!(
            unexpected
                .to_string()
                .starts_with("risposta inattesa per pairingStatus: unexpected reply: statusReport")
        );
        assert_eq!(
            absent.to_string(),
            AdminError::EndpointAbsent {
                kind: totum_daemon::admin::EndpointKind::Admin,
                endpoint: Path::new("/stato/admin.sock").to_path_buf(),
            }
            .to_string()
        );
        assert!(
            matches!(unexpected, PollError::Unexpected { ref found } if found == "unexpected reply: statusReport")
        );
    }

    #[test]
    fn a_status_reply_is_a_report_or_a_typed_refusal() {
        let report = PairingStatusReport {
            phase: PairingPhase::Listening,
            pairing_id: Some("0f1e2d3c4b5a69788796a5b4c3d2e1f0".to_owned()),
            expires_at_ms: Some(1_765_450_000_000),
            pending: None,
            reason: None,
            conflict: None,
        };
        assert_eq!(
            status_reply(AdminMessage::PairingStatusReport(report.clone())).expect("rapporto"),
            report
        );

        // Il servizio che rifiuta lo stato dichiara la finestra persa.
        let refusal = status_reply(AdminMessage::PairingError(PairingError {
            code: PairingReason::Unavailable,
            detail: "servizio non disponibile".to_owned(),
        }))
        .expect_err("un rifiuto non è uno stato");
        assert!(refusal.daemon_gone());
        assert!(matches!(
            refusal,
            PollError::Refused { reason: PairingReason::Unavailable, ref detail } if detail == "servizio non disponibile"
        ));

        // Un'altra risposta valida è inattesa e non dice nulla sul daemon.
        let other = status_reply(AdminMessage::PairingDecision(
            totum_contract::surface_a::PairingDecision {
                accepted: true,
                reason: None,
            },
        ))
        .expect_err("una decisione non è uno stato");
        assert!(!other.daemon_gone());
        let json = serde_json::to_value(PairingDecisionView {
            accepted: true,
            reason: None,
        })
        .expect("serializzabile");
        assert_eq!(
            json,
            serde_json::json!({ "accepted": true, "reason": null })
        );
        let json = serde_json::to_value(PairingDecisionView {
            accepted: false,
            reason: Some(PairingReason::LocalConfirmation),
        })
        .expect("serializzabile");
        assert_eq!(
            json,
            serde_json::json!({ "accepted": false, "reason": "localConfirmation" })
        );
    }
}
