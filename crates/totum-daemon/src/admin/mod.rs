//! Canale amministrativo locale per account (D5.1 su macOS, D5.2 su Linux,
//! D5.3 su Windows).
//!
//! Il modulo implementa **un solo endpoint amministrativo** per account:
//! `admin.sock`, un socket di dominio Unix nella radice verificata su macOS e
//! Linux, e una named pipe `\\.\pipe\totum-admin-<SID>` derivata dal token su
//! Windows. Ogni frame è un prefisso di lunghezza unsigned a 32 bit big-endian
//! seguito da un documento JSON UTF-8 del crate [`totum_contract`]: il
//! prefisso è trasporto, non envelope.
//!
//! Da M3.2 le primitive dell'endpoint su socket di dominio Unix — creazione
//! protetta, evidenza, recupero del residuo e cornice — sono comuni all'endpoint
//! del controller di prova ([`crate::controller`]) e si specializzano sulla
//! tipologia [`EndpointKind`]: il codice non è duplicato. Da M3.3 (AD-033) lo
//! stesso vale per il backend Windows su named pipe, che si specializza sul
//! prefisso del nome e sul limite delle istanze: cornice, handle sovrapposto,
//! autenticazione dei due estremi e creazione delle istanze sono condivisi.
//!
//! Regole:
//!
//! - solo `getStatus` della superficie A è servito, con la versione di lavoro
//!   del contratto e la correlazione con l'identificatore della richiesta; dal
//!   M2.3 il rapporto porta il riepilogo dell'hub residente (AD-030), letto da
//!   una cella che il thread dell'hub aggiorna e che qui si copia senza mai
//!   attendere l'hub;
//! - la lunghezza è validata prima di allocare il corpo: zero e valori oltre
//!   [`totum_contract::MAX_MESSAGE_BYTES`] sono rifiutati;
//! - entrambi gli estremi verificano l'account dell'altro: UID del peer su
//!   macOS e Linux, SID del token del client impersonato dal server e processo
//!   più token del server ispezionati dal client su Windows. Un account diverso
//!   o una verifica impossibile chiude la connessione. Due processi dello stesso
//!   account restano indistinguibili: l'identità è dell'account, non
//!   dell'eseguibile;
//! - la scoperta del client è in sola lettura: nessuna directory, file, ACL o
//!   pipe viene creata, `state.lock` non viene aperto e nessun servizio parte;
//! - su Unix un endpoint residuo viene rimosso soltanto sotto il lock, se
//!   esiste l'evidenza persistita della sua creazione da parte di Totum e se
//!   tipo, proprietario, protezioni e sonda coincidono. Su Windows non esistono
//!   residui, evidenze o recupero: la prima istanza usa
//!   `FILE_FLAG_FIRST_PIPE_INSTANCE` e un nome già occupato è un rifiuto senza
//!   rimozione;
//! - lo scambio è limitato nel tempo complessivo e le connessioni servite sono
//!   limitate; un client lento o malformato non arresta il daemon.

mod error;
pub(crate) mod manage;
mod protocol;
mod status;

#[cfg(unix)]
pub(crate) mod client;
#[cfg(unix)]
pub(crate) mod endpoint;
// Cornice dei canali locali su socket di dominio Unix: condivisa
// dall'endpoint amministrativo e da quello del controller.
#[cfg(unix)]
pub(crate) mod frame;
#[cfg(unix)]
pub(crate) mod server;
#[cfg(unix)]
#[cfg(test)]
mod tests;

#[cfg(windows)]
mod windows;

// Il backend Windows su named pipe (D5.3) è condiviso, dal M3.3, con
// l'endpoint del controller: stessa cornice, stesso handle sovrapposto, stesse
// verifiche dei due estremi. Con gli stessi percorsi del backend Unix
// ([`frame`], [`Lead`]) il codice che li usa non distingue la piattaforma.
#[cfg(windows)]
pub(crate) use windows::frame;
#[cfg(windows)]
pub(crate) use windows::pipe;
#[cfg(windows)]
pub(crate) use windows::{
    PipeEndpoint, authenticate_client, expected_daemon_path, pipe_connect_error, pipe_name,
    verify_server,
};
// Il rilevatore d'impersonazione serve alle prove del controller, che stanno
// in un altro modulo: esiste soltanto nelle build di prova.
#[cfg(all(windows, test))]
pub(crate) use windows::is_impersonating;

/// Esito dell'attesa del primo byte di un frame.
///
/// Una connessione di `watch` resta muta per ore: il primo byte si attende
/// senza scadenza — o entro la pazienza del client — e soltanto da lì parte la
/// scadenza entro cui il frame iniziato deve completarsi.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Lead {
    /// Il primo byte è arrivato.
    Byte(u8),
    /// Il peer ha chiuso la connessione.
    Closed,
    /// Con una pazienza, nessun byte è arrivato entro quel tempo: la
    /// connessione resta aperta e il frame non è iniziato.
    Silent,
}

#[cfg(unix)]
pub use client::{admin_exchange, pairing_exchange, query_status, status_endpoint};
pub use error::AdminError;
#[cfg(unix)]
pub use server::Listener;
pub use status::Status;
pub use totum_contract::surface_a::{
    AdapterSummary, AdapterSummaryState, ChannelSummary, ControllerError, ControllerErrorCode,
    ControllerList, ControllerRevoked, ControllerView, ControllerViewState, HubSummary,
    HubSummaryState, ListControllers, OpenPairing, PairingConfirm, PairingDecision, PairingError,
    PairingOpened, PairingPending, PairingPhase, PairingReason, PairingStatus, PairingStatusReport,
    RevokeController, SessionCounts, SessionStateCount,
};
pub use totum_contract::{AdminMessage, IdentityState, StatusReport};
#[cfg(windows)]
pub use windows::Listener;
#[cfg(windows)]
pub use windows::{admin_exchange, pairing_exchange, query_status, status_endpoint};

#[cfg(any(target_os = "macos", target_os = "linux"))]
use crate::platform::Consumer;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use totum_contract::{ADMIN_SURFACE_VERSION, Body, CorrelationId, Envelope, Message};

/// Nome del socket amministrativo nella radice di stato per account.
///
/// Esiste soltanto su macOS e Linux: su Windows l'indirizzo è il nome della
/// pipe, derivato dal SID e non da un percorso.
pub const SOCKET_FILE: &str = "admin.sock";

/// Nome dell'evidenza persistita della creazione del socket.
///
/// Formato `totum-admin-sock v1 <dispositivo> <inode>\n`, al massimo 128 byte;
/// esiste soltanto mentre esiste il socket che descrive. Non esiste su Windows.
pub const EVIDENCE_FILE: &str = "admin.sock.evidence";

/// Nome del socket del controller di prova nella radice di stato (M3.2).
///
/// Esiste soltanto se `local-test` è attivo con i grant fissi, e soltanto su
/// macOS e Linux.
pub const CONTROLLER_SOCKET_FILE: &str = "controller.sock";

/// Nome dell'evidenza persistita della creazione del socket del controller.
///
/// Stesso formato dell'evidenza amministrativa, con il magico
/// `totum-controller-sock`: le due evidenze non sono intercambiabili.
pub const CONTROLLER_EVIDENCE_FILE: &str = "controller.sock.evidence";

/// Tipologia di endpoint locale del daemon.
///
/// Ogni tipologia ha il proprio endpoint, la propria evidenza e il proprio slot
/// della radice: due listener della stessa tipologia sulla stessa radice sono
/// esclusi, mentre l'endpoint amministrativo e quello del controller
/// coesistono. Il tipo esiste su ogni piattaforma perché le diagnosi
/// ([`AdminError`]) lo portano; su macOS e Linux ogni tipologia ha il suo
/// socket di dominio Unix, su Windows il proprio nome di named pipe.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndpointKind {
    /// Il canale amministrativo, `admin.sock` (D5.1, D5.2).
    Admin,
    /// L'endpoint del controller di prova, `controller.sock` (M3.2, AD-032).
    Controller,
}

impl EndpointKind {
    /// Nome del socket nella radice di stato.
    pub const fn socket_file(self) -> &'static str {
        match self {
            Self::Admin => SOCKET_FILE,
            Self::Controller => CONTROLLER_SOCKET_FILE,
        }
    }

    /// Nome dell'evidenza persistita della creazione, accanto al socket.
    pub const fn evidence_file(self) -> &'static str {
        match self {
            Self::Admin => EVIDENCE_FILE,
            Self::Controller => CONTROLLER_EVIDENCE_FILE,
        }
    }

    /// Etichetta con cui le diagnosi nominano l'endpoint.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Admin => "amministrativo",
            Self::Controller => "del controller",
        }
    }

    /// Magico dell'evidenza: distingue il formato dei due endpoint, così
    /// l'evidenza di un socket non può dichiarare la creazione dell'altro.
    #[cfg(unix)]
    pub(crate) const fn evidence_magic(self) -> &'static str {
        match self {
            Self::Admin => "totum-admin-sock",
            Self::Controller => "totum-controller-sock",
        }
    }

    /// Prefisso del nome della named pipe (Windows): il nome completo è il
    /// prefisso seguito dal SID dell'account, e i due endpoint hanno namespace
    /// distinti.
    #[cfg(windows)]
    pub(crate) const fn pipe_prefix(self) -> &'static str {
        match self {
            Self::Admin => r"\\.\pipe\totum-admin-",
            Self::Controller => r"\\.\pipe\totum-controller-",
        }
    }

    /// Slot della radice che l'endpoint occupa per tutta la sua vita.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn consumer(self) -> Consumer {
        match self {
            Self::Admin => Consumer::Admin,
            Self::Controller => Consumer::Controller,
        }
    }

    /// Nome del thread della sonda di connessione.
    #[cfg(unix)]
    pub(crate) const fn probe_thread(self) -> &'static str {
        match self {
            Self::Admin => "totum-admin-probe",
            Self::Controller => "totum-controller-probe",
        }
    }
}

/// Limite totale di uno scambio richiesta/risposta, dalla connessione alla
/// chiusura. Vale anche per un peer che invia i byte lentamente.
pub const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(5);

/// Numero massimo di connessioni servite contemporaneamente. Le connessioni in
/// eccesso vengono chiuse subito, senza coda applicativa illimitata.
pub const MAX_CONNECTIONS: usize = 8;

/// Servizi del processo residente collegati al canale amministrativo: la
/// finestra di pairing (D12 P6) e l'amministrazione dei controller (D14).
///
/// Il listener la crea vuota e il thread dell'hub vi collega i servizi
/// all'avvio, prima che il canale serva connessioni. Una richiesta arrivata
/// senza servizio riceve `unavailable`: non esiste un cambio di cornice.
#[derive(Clone, Debug, Default)]
pub(crate) struct ResidentHandle {
    pairing: Arc<Mutex<Option<Arc<crate::pairing::endpoint::Service>>>>,
    manage: Arc<Mutex<Option<manage::Link>>>,
}

impl ResidentHandle {
    /// Collega il servizio della finestra; un secondo collegamento sostituisce
    /// il primo.
    pub(crate) fn attach_pairing(&self, service: Arc<crate::pairing::endpoint::Service>) {
        *self.pairing.lock().unwrap_or_else(PoisonError::into_inner) = Some(service);
    }

    /// Collega l'amministrazione dei controller e lo stato del canale (D14).
    pub(crate) fn attach_manage(&self, link: manage::Link) {
        *self.manage.lock().unwrap_or_else(PoisonError::into_inner) = Some(link);
    }

    fn service(&self) -> Option<Arc<crate::pairing::endpoint::Service>> {
        self.pairing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn manage(&self) -> Option<manage::Link> {
        self.manage
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// Risposta a una richiesta della superficie A, con la correlazione della
/// richiesta; `None` per una richiesta che il canale non serve.
pub(crate) fn respond(
    status: &Status,
    pairing: &ResidentHandle,
    envelope: Envelope,
    body: Body,
) -> Option<Message> {
    use crate::pairing::endpoint::{StatusView, now_ms};
    use totum_contract::surface_a::{PairingDecision, PairingOpened, PairingStatusReport};

    let Body::Admin(body) = body else {
        return None;
    };
    match body {
        AdminMessage::GetStatus(_) => {
            let channel = pairing.manage().map(|link| link.channel);
            status.report(&envelope, channel).ok()
        }
        AdminMessage::ListControllers(_) => {
            let body = match pairing.manage() {
                Some(link) => match manage::list(&link.shared) {
                    Ok(list) => AdminMessage::ControllerList(list),
                    Err(refusal) => manage::refusal_message(refusal),
                },
                None => manage::refusal_message(unmanaged()),
            };
            reply(&envelope, body)
        }
        AdminMessage::RevokeController(revoke) => {
            let body = match pairing.manage() {
                Some(link) => match manage::request_revoke(&link, &revoke.controller_id) {
                    Ok(revoked) => AdminMessage::ControllerRevoked(
                        totum_contract::surface_a::ControllerRevoked {
                            controller_id: revoke.controller_id,
                            changed: revoked.changed,
                            grant_revision: revoked.grant_revision,
                        },
                    ),
                    Err(refusal) => manage::refusal_message(refusal),
                },
                None => manage::refusal_message(unmanaged()),
            };
            reply(&envelope, body)
        }
        AdminMessage::OpenPairing(_) => {
            let Some(service) = pairing.service() else {
                return pairing_error(
                    &envelope,
                    PairingReason::Unavailable,
                    "il processo non serve finestre di pairing",
                );
            };
            match service.open(now_ms()) {
                Ok(opened) => reply(
                    &envelope,
                    AdminMessage::PairingOpened(PairingOpened {
                        pairing_id: opened.pairing_id,
                        qr: opened.qr,
                        manual: opened.manual,
                        short_code: opened.short_code,
                        expires_at_ms: opened.expires_at_ms,
                    }),
                ),
                Err(error) => pairing_error(&envelope, error.reason, &error.detail),
            }
        }
        AdminMessage::PairingStatus(_) => {
            let view = pairing
                .service()
                .map(|service| service.status())
                .unwrap_or_else(StatusView::inactive);
            reply(
                &envelope,
                AdminMessage::PairingStatusReport(PairingStatusReport {
                    phase: view.phase,
                    pairing_id: view.pairing_id,
                    expires_at_ms: view.expires_at_ms,
                    pending: view.pending,
                    reason: view.reason,
                }),
            )
        }
        AdminMessage::PairingConfirm(confirm) => {
            let Some(service) = pairing.service() else {
                return pairing_error(
                    &envelope,
                    PairingReason::Unavailable,
                    "il processo non serve finestre di pairing",
                );
            };
            match service.confirm(&confirm.pairing_id, confirm.accepted) {
                Ok(decision) => reply(
                    &envelope,
                    AdminMessage::PairingDecision(PairingDecision {
                        accepted: decision.accepted,
                        reason: decision.reason,
                    }),
                ),
                Err(error) => pairing_error(&envelope, error.reason, &error.detail),
            }
        }
        _ => None,
    }
}

/// Rifiuto di un processo che non amministra i controller.
fn unmanaged() -> manage::Refusal {
    manage::Refusal {
        code: totum_contract::surface_a::ControllerErrorCode::Unavailable,
        detail: "il processo non amministra i controller".to_owned(),
    }
}

/// Risposta con la correlazione della richiesta e la versione della superficie.
fn reply(request: &Envelope, body: AdminMessage) -> Option<Message> {
    let correlation = CorrelationId::new(request.message_id.as_str()).ok()?;
    let mut envelope = Envelope::new(
        request.surface,
        ADMIN_SURFACE_VERSION,
        request.message_id.clone(),
        body.message_type(),
    );
    envelope.correlation_id = Some(correlation);
    Some(Message {
        envelope,
        body: Body::Admin(body),
    })
}

/// Rifiuto della finestra, con un dettaglio breve e senza caratteri di
/// controllo.
fn pairing_error(request: &Envelope, code: PairingReason, detail: &str) -> Option<Message> {
    let detail: String = detail
        .chars()
        .filter(|character| !character.is_control())
        .take(200)
        .collect();
    let detail = if detail.is_empty() {
        "richiesta rifiutata".to_owned()
    } else {
        detail
    };
    reply(
        request,
        AdminMessage::PairingError(totum_contract::surface_a::PairingError { code, detail }),
    )
}
