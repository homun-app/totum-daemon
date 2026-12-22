//! Prove di unità del canale amministrativo: framing, rami di rifiuto
//! dell'account e contenuto della risposta.
//!
//! I due rifiuti per account vengono provati su ingressi costruiti: creare due
//! UID reali richiede privilegi e appartiene all'harness TB-08. La verifica
//! nativa dello stesso account è coperta dalle prove d'integrazione con binari
//! reali, che parlano al daemon vero.

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use totum_contract::{
    ADMIN_SURFACE_VERSION, AdminMessage, ApiSurface, Body, DecodeError, Envelope, IdentityState,
    Message, MessageId, MessageType, decode, encode,
};

use super::client::require_server_account;
use super::frame::{read_document, write_document};
use super::server::require_same_account;
use super::{AdminError, EXCHANGE_TIMEOUT, ResidentHandle, Status, manage, projects, respond};
use crate::identity;
use crate::platform;

fn request() -> Envelope {
    Envelope::new(
        ApiSurface::Admin,
        ADMIN_SURFACE_VERSION,
        MessageId::new("status.test.1").expect("identificatore valido"),
        MessageType::GetStatus,
    )
}

#[test]
fn a_document_round_trips_with_its_length_prefix() {
    let (mut writer, mut reader) = UnixStream::pair().expect("coppia di socket");
    let deadline = Instant::now() + EXCHANGE_TIMEOUT;
    let document = br#"{"surface":"admin"}"#;
    write_document(&mut writer, document, deadline).expect("frame scritto");
    drop(writer);
    let read = read_document(&mut reader, deadline).expect("frame letto");
    assert_eq!(read, document);
}

#[test]
fn a_document_sent_byte_by_byte_is_reassembled() {
    let (mut writer, mut reader) = UnixStream::pair().expect("coppia di socket");
    let document = br#"{"surface":"admin","slow":true}"#.to_vec();
    let sent = document.clone();
    let sender = thread::spawn(move || {
        let mut frame = Vec::new();
        frame.extend_from_slice(&(sent.len() as u32).to_be_bytes());
        frame.extend_from_slice(&sent);
        for byte in frame {
            writer.write_all(&[byte]).expect("byte scritto");
            thread::sleep(Duration::from_millis(2));
        }
    });
    let deadline = Instant::now() + EXCHANGE_TIMEOUT;
    let read = read_document(&mut reader, deadline).expect("frame riassemblato");
    sender.join().expect("mittente terminato");
    assert_eq!(read, document);
}

#[test]
fn a_zero_length_frame_is_refused_without_reading_a_body() {
    let (mut writer, mut reader) = UnixStream::pair().expect("coppia di socket");
    writer.write_all(&0u32.to_be_bytes()).expect("intestazione");
    let deadline = Instant::now() + EXCHANGE_TIMEOUT;
    assert!(matches!(
        read_document(&mut reader, deadline),
        Err(AdminError::EmptyFrame)
    ));
}

#[test]
fn a_frame_over_the_contract_limit_is_refused_before_allocating() {
    let (mut writer, mut reader) = UnixStream::pair().expect("coppia di socket");
    let length = (totum_contract::MAX_MESSAGE_BYTES + 1) as u32;
    writer
        .write_all(&length.to_be_bytes())
        .expect("intestazione");
    let deadline = Instant::now() + EXCHANGE_TIMEOUT;
    match read_document(&mut reader, deadline) {
        Err(AdminError::OversizedFrame { found, limit }) => {
            assert_eq!(found, totum_contract::MAX_MESSAGE_BYTES + 1);
            assert_eq!(limit, totum_contract::MAX_MESSAGE_BYTES);
        }
        other => panic!("atteso un frame oltre il limite, trovato {other:?}"),
    }
}

#[test]
fn a_truncated_frame_is_reported_as_such() {
    let (mut writer, mut reader) = UnixStream::pair().expect("coppia di socket");
    writer
        .write_all(&10u32.to_be_bytes())
        .expect("intestazione");
    writer.write_all(b"abc").expect("corpo parziale");
    drop(writer);
    let deadline = Instant::now() + EXCHANGE_TIMEOUT;
    assert!(matches!(
        read_document(&mut reader, deadline),
        Err(AdminError::TruncatedFrame)
    ));
}

#[test]
fn a_stalled_sender_ends_the_exchange_at_the_deadline() {
    let (mut writer, mut reader) = UnixStream::pair().expect("coppia di socket");
    writer.write_all(&[0, 0]).expect("intestazione parziale");
    let deadline = Instant::now() + Duration::from_millis(200);
    let started = Instant::now();
    let outcome = read_document(&mut reader, deadline);
    assert!(
        matches!(outcome, Err(AdminError::Timeout { .. })),
        "atteso un timeout, trovato {outcome:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "lo scambio è terminato oltre il limite: {:?}",
        started.elapsed()
    );
    drop(writer);
}

#[test]
fn a_reader_never_gets_a_success_response_past_the_deadline() {
    // La scrittura usa la stessa scadenza: una risposta che non può essere
    // consegnata entro il limite è un timeout, non una scrittura parziale
    // dichiarata riuscita.
    let (mut writer, _reader) = UnixStream::pair().expect("coppia di socket");
    let deadline = Instant::now() + Duration::from_millis(1);
    thread::sleep(Duration::from_millis(5));
    let outcome = write_document(&mut writer, b"{}", deadline);
    assert!(
        matches!(outcome, Err(AdminError::Timeout { .. })),
        "atteso un timeout, trovato {outcome:?}"
    );
}

#[test]
fn the_same_account_is_accepted_and_a_foreign_or_unreadable_peer_is_refused() {
    let expected = platform::euid();
    assert!(require_same_account(Ok(expected), expected).is_ok());
    assert!(matches!(
        require_same_account(Ok(expected.wrapping_add(1)), expected),
        Err(AdminError::ForeignClient { .. })
    ));
    assert!(matches!(
        require_same_account(Err(std::io::Error::from_raw_os_error(1)), expected),
        Err(AdminError::PeerUnavailable { .. })
    ));

    assert!(require_server_account(Ok(expected), expected).is_ok());
    assert!(matches!(
        require_server_account(Ok(expected.wrapping_add(1)), expected),
        Err(AdminError::ForeignServer { .. })
    ));
    assert!(matches!(
        require_server_account(Err(std::io::Error::from_raw_os_error(1)), expected),
        Err(AdminError::PeerUnavailable { .. })
    ));
}

#[test]
fn the_report_carries_the_daemon_version_the_real_identity_and_the_correlation() {
    let status = Status::new(&identity::Identity::initial());
    assert_eq!(status.hub_version(), env!("CARGO_PKG_VERSION"));
    let request = request();
    let response = status
        .report(&request, None, None)
        .expect("risposta costruita");
    assert_eq!(response.envelope.surface, ApiSurface::Admin);
    assert_eq!(response.envelope.message_type, MessageType::StatusReport);
    assert_eq!(response.envelope.version, ADMIN_SURFACE_VERSION);
    assert_eq!(
        response
            .envelope
            .correlation_id
            .as_ref()
            .map(|id| id.as_str()),
        Some("status.test.1")
    );
    let Body::Admin(AdminMessage::StatusReport(report)) = &response.body else {
        panic!("atteso uno statusReport");
    };
    assert_eq!(report.hub_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(report.identity, IdentityState::NotInitialized);

    let text = encode(&response).expect("risposta codificabile");
    let decoded = decode(text.as_bytes()).expect("risposta decodificabile");
    assert_eq!(decoded, response);
}

#[test]
fn an_incompatible_version_is_classified() {
    // La superficie admin accetta solo la maggiore 1: una maggiore diversa è
    // rifiutata dalla decodifica, non reinterpretata.
    let error = decode(
        br#"{"surface":"admin","version":{"major":2,"minor":0},"id":"r.1","type":"getStatus"}"#,
    )
    .expect_err("versione incompatibile");
    assert!(matches!(error, DecodeError::IncompatibleVersion { .. }));
}

/// Radice temporanea per provare il servizio della finestra senza toccare il
/// profilo reale.
struct PairingScratch(std::path::PathBuf);

impl PairingScratch {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/admin-pairing-tests");
        std::fs::create_dir_all(&base).expect("directory di prova");
        let path = base.join(format!(
            "{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("radice di prova");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
            .expect("permessi della radice di prova");
        Self(path)
    }

    fn shared(&self) -> platform::SharedRoot {
        let root = platform::prepare_root(&self.0).expect("radice verificata");
        let mut locked = platform::lock(root).expect("lock");
        identity::initialize(&mut locked).expect("identità iniziale");
        locked.share()
    }
}

impl Drop for PairingScratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn pairing_envelope(kind: MessageType, id: &str) -> Envelope {
    Envelope::new(
        ApiSurface::Admin,
        ADMIN_SURFACE_VERSION,
        MessageId::new(id).expect("identificatore valido"),
        kind,
    )
}

#[test]
fn pairing_requests_are_routed_with_their_correlation_and_refusals() {
    use super::{ResidentHandle, respond};
    use crate::pairing::endpoint;
    use totum_contract::surface_a::{
        CancelPairing, OpenPairing, PairingConfirm, PairingPhase, PairingReason, PairingStatus,
        PairingStatusReport,
    };

    let scratch = PairingScratch::new();
    let shared = scratch.shared();
    let (jobs, _receiver) = std::sync::mpsc::channel();
    let service = std::sync::Arc::new(endpoint::Service::new(shared, jobs, None));
    let handle = ResidentHandle::default();
    handle.attach_pairing(std::sync::Arc::clone(&service));
    let status = Status::new(&identity::Identity::initial());

    // Nessuna finestra: `pairingStatus` risponde `inactive` senza servizio.
    let empty = ResidentHandle::default();
    let response = respond(
        &status,
        &empty,
        pairing_envelope(MessageType::PairingStatus, "pair.empty"),
        Body::Admin(AdminMessage::PairingStatus(PairingStatus {})),
    )
    .expect("stato senza finestra");
    assert_eq!(
        response
            .envelope
            .correlation_id
            .as_ref()
            .map(|id| id.as_str()),
        Some("pair.empty")
    );
    let Body::Admin(AdminMessage::PairingStatusReport(report)) = &response.body else {
        panic!("atteso un pairingStatusReport");
    };
    assert_eq!(report.phase, PairingPhase::Inactive);

    // Senza servizio collegato l'apertura è `unavailable`.
    let response = respond(
        &status,
        &empty,
        pairing_envelope(MessageType::OpenPairing, "pair.unavailable"),
        Body::Admin(AdminMessage::OpenPairing(OpenPairing {})),
    )
    .expect("rifiuto disponibile");
    let Body::Admin(AdminMessage::PairingError(error)) = &response.body else {
        panic!("atteso un pairingError");
    };
    assert_eq!(error.code, PairingReason::Unavailable);

    // Con il servizio la finestra si apre e la seconda apertura è rifiutata.
    let response = respond(
        &status,
        &handle,
        pairing_envelope(MessageType::OpenPairing, "pair.open"),
        Body::Admin(AdminMessage::OpenPairing(OpenPairing {})),
    )
    .expect("finestra aperta");
    let Body::Admin(AdminMessage::PairingOpened(opened)) = &response.body else {
        panic!("atteso un pairingOpened");
    };
    assert!(opened.qr.starts_with("totum://pair/1?"));
    assert_eq!(opened.short_code.len(), 6);
    assert_eq!(
        response
            .envelope
            .correlation_id
            .as_ref()
            .map(|id| id.as_str()),
        Some("pair.open")
    );

    // AD-070: una seconda apertura restituisce la stessa finestra in ascolto
    // — stesso identificativo, stesso QR, stesso codice breve —, così chi la
    // chiede la riprende.
    let response = respond(
        &status,
        &handle,
        pairing_envelope(MessageType::OpenPairing, "pair.again"),
        Body::Admin(AdminMessage::OpenPairing(OpenPairing {})),
    )
    .expect("finestra ripresa");
    let Body::Admin(AdminMessage::PairingOpened(again)) = &response.body else {
        panic!("atteso un pairingOpened, ricevuto {:?}", response.body);
    };
    assert_eq!(again, opened);

    // La conferma in fase di ascolto è `wrongPhase`, anche con i grant.
    let response = respond(
        &status,
        &handle,
        pairing_envelope(MessageType::PairingConfirm, "pair.confirm"),
        Body::Admin(AdminMessage::PairingConfirm(PairingConfirm {
            pairing_id: opened.pairing_id.clone(),
            accepted: true,
            grants: Some(totum_contract::GrantSet::none()),
        })),
    )
    .expect("rifiuto disponibile");
    let Body::Admin(AdminMessage::PairingError(error)) = &response.body else {
        panic!("atteso un pairingError");
    };
    assert_eq!(error.code, PairingReason::WrongPhase);

    // Lo stato riporta la finestra in ascolto con identificativo e scadenza.
    let Body::Admin(AdminMessage::PairingStatusReport(PairingStatusReport {
        phase,
        pairing_id,
        conflict,
        ..
    })) = respond(
        &status,
        &handle,
        pairing_envelope(MessageType::PairingStatus, "pair.status"),
        Body::Admin(AdminMessage::PairingStatus(PairingStatus {})),
    )
    .expect("stato della finestra")
    .body
    else {
        panic!("atteso un pairingStatusReport");
    };
    assert_eq!(phase, PairingPhase::Listening);
    assert_eq!(pairing_id.as_deref(), Some(opened.pairing_id.as_str()));
    assert!(conflict.is_none());

    // AD-070: `cancelPairing` chiude la finestra in ascolto e risponde con il
    // rapporto dopo l'annullamento; l'apertura successiva è una finestra nuova.
    let Body::Admin(AdminMessage::PairingStatusReport(cancelled)) = respond(
        &status,
        &handle,
        pairing_envelope(MessageType::CancelPairing, "pair.cancel"),
        Body::Admin(AdminMessage::CancelPairing(CancelPairing {})),
    )
    .expect("finestra annullata")
    .body
    else {
        panic!("atteso un pairingStatusReport");
    };
    assert_eq!(cancelled.phase, PairingPhase::Cancelled);
    assert_eq!(cancelled.reason, Some(PairingReason::Cancelled));
    assert_eq!(
        cancelled.pairing_id.as_deref(),
        Some(opened.pairing_id.as_str())
    );
    // Senza servizio anche l'annullamento è `unavailable`.
    let response = respond(
        &status,
        &empty,
        pairing_envelope(MessageType::CancelPairing, "pair.cancel.empty"),
        Body::Admin(AdminMessage::CancelPairing(CancelPairing {})),
    )
    .expect("rifiuto disponibile");
    let Body::Admin(AdminMessage::PairingError(error)) = &response.body else {
        panic!("atteso un pairingError");
    };
    assert_eq!(error.code, PairingReason::Unavailable);

    let Body::Admin(AdminMessage::PairingOpened(fresh)) = respond(
        &status,
        &handle,
        pairing_envelope(MessageType::OpenPairing, "pair.fresh"),
        Body::Admin(AdminMessage::OpenPairing(OpenPairing {})),
    )
    .expect("finestra nuova")
    .body
    else {
        panic!("atteso un pairingOpened");
    };
    assert_ne!(fresh.pairing_id, opened.pairing_id);

    // `getStatus` resta servito con la correlazione.
    let Body::Admin(AdminMessage::StatusReport(report)) = respond(
        &status,
        &handle,
        request(),
        Body::Admin(AdminMessage::GetStatus(
            totum_contract::surface_a::GetStatus {},
        )),
    )
    .expect("statusReport")
    .body
    else {
        panic!("atteso uno statusReport");
    };
    assert_eq!(report.hub_version, env!("CARGO_PKG_VERSION"));
    // AD-072: l'identificativo di build è l'impronta dell'eseguibile del
    // processo — qui quello delle prove.
    let expected = super::build_id_of(&std::env::current_exe().expect("eseguibile"))
        .expect("impronta dell'eseguibile");
    assert_eq!(report.build_id.as_deref(), Some(expected.as_str()));
    assert_eq!(status.build_id(), Some(expected.as_str()));
    let mut encoded = serde_json::to_value(&report).expect("serializzabile");
    assert_eq!(encoded["buildId"], expected);
    encoded.as_object_mut().expect("oggetto").remove("buildId");
    assert!(
        !serde_json::to_string(&encoded)
            .expect("serializzabile")
            .contains("buildId"),
        "senza il campo il rapporto non lo scrive"
    );
}

#[test]
fn controller_requests_without_a_resident_link_are_refused_as_unavailable() {
    use super::{ResidentHandle, respond};
    use totum_contract::surface_a::{ControllerErrorCode, ListControllers, RevokeController};

    let status = Status::new(&identity::Identity::initial());
    let empty = ResidentHandle::default();
    for (kind, id, body) in [
        (
            MessageType::ListControllers,
            "manage.list",
            AdminMessage::ListControllers(ListControllers {}),
        ),
        (
            MessageType::RevokeController,
            "manage.revoke",
            AdminMessage::RevokeController(RevokeController {
                controller_id: "aa".repeat(16),
            }),
        ),
        // AD-071: i permessi e il nome, come la revoca.
        (
            MessageType::SetControllerGrants,
            "manage.grants",
            AdminMessage::SetControllerGrants(totum_contract::SetControllerGrants {
                controller_id: "aa".repeat(16),
                grants: totum_contract::GrantSet::none(),
                confirmed: true,
            }),
        ),
        (
            MessageType::RenameController,
            "manage.rename",
            AdminMessage::RenameController(totum_contract::RenameController {
                controller_id: "aa".repeat(16),
                name: "Telefono".to_owned(),
            }),
        ),
    ] {
        let response = respond(
            &status,
            &empty,
            pairing_envelope(kind, id),
            Body::Admin(body),
        )
        .expect("rifiuto tipizzato");
        assert_eq!(
            response
                .envelope
                .correlation_id
                .as_ref()
                .map(|value| value.as_str()),
            Some(id)
        );
        let Body::Admin(AdminMessage::ControllerError(error)) = &response.body else {
            panic!("atteso un controllerError, ricevuto {:?}", response.body);
        };
        assert_eq!(error.code, ControllerErrorCode::Unavailable);
    }

    // Senza collegamento lo stato non dichiara il canale.
    let response = respond(
        &status,
        &empty,
        pairing_envelope(MessageType::GetStatus, "manage.status"),
        Body::Admin(AdminMessage::GetStatus(totum_contract::GetStatus {})),
    )
    .expect("rapporto");
    let Body::Admin(AdminMessage::StatusReport(report)) = &response.body else {
        panic!("atteso uno statusReport");
    };
    assert_eq!(report.channel, None);
    assert_eq!(
        report.log, None,
        "senza log collegato il rapporto non lo dichiara"
    );

    // D16: senza un log aperto `readLog` riceve il rifiuto tipizzato, con la
    // correlazione della richiesta, e non una chiusura muta.
    let response = respond(
        &status,
        &empty,
        pairing_envelope(MessageType::ReadLog, "log.unavailable"),
        Body::Admin(AdminMessage::ReadLog(totum_contract::ReadLog::default())),
    )
    .expect("rifiuto tipizzato");
    assert_eq!(
        response
            .envelope
            .correlation_id
            .as_ref()
            .map(|value| value.as_str()),
        Some("log.unavailable")
    );
    let Body::Admin(AdminMessage::LogError(error)) = &response.body else {
        panic!("atteso un logError, ricevuto {:?}", response.body);
    };
    assert_eq!(
        error.code,
        totum_contract::surface_a::LogErrorCode::LogUnavailable
    );

    // Con il log dichiarato indisponibile — l'apertura è fallita — lo stato
    // lo dice e il rifiuto resta lo stesso.
    let unavailable = ResidentHandle::default();
    unavailable.attach_log(None);
    let response = respond(
        &status,
        &unavailable,
        pairing_envelope(MessageType::GetStatus, "log.status"),
        Body::Admin(AdminMessage::GetStatus(totum_contract::GetStatus {})),
    )
    .expect("rapporto");
    let Body::Admin(AdminMessage::StatusReport(report)) = &response.body else {
        panic!("atteso uno statusReport");
    };
    assert_eq!(
        report.log,
        Some(totum_contract::surface_a::LogSummary::Unavailable)
    );
}

/// N7: le tre richieste sui progetti, senza collegamento al residente,
/// ricevono il rifiuto tipizzato `unavailable` con la correlazione della
/// richiesta — non una chiusura muta.
#[test]
fn project_requests_without_a_resident_link_are_refused_as_unavailable() {
    use totum_contract::surface_a::{
        AddProject, ListLocalProjects, ProjectErrorCode, RemoveProject,
    };

    let status = Status::new(&identity::Identity::initial());
    let empty = ResidentHandle::default();
    for (kind, id, body) in [
        (
            MessageType::ListLocalProjects,
            "projects.list",
            AdminMessage::ListLocalProjects(ListLocalProjects {}),
        ),
        (
            MessageType::AddProject,
            "projects.add",
            AdminMessage::AddProject(AddProject {
                path: "/projects/alpha".to_owned(),
                label: None,
                confirmed: true,
            }),
        ),
        (
            MessageType::RemoveProject,
            "projects.remove",
            AdminMessage::RemoveProject(RemoveProject {
                project_id: "prj.0123456789abcdef".to_owned(),
            }),
        ),
    ] {
        let response = respond(
            &status,
            &empty,
            pairing_envelope(kind, id),
            Body::Admin(body),
        )
        .expect("rifiuto tipizzato");
        assert_eq!(
            response
                .envelope
                .correlation_id
                .as_ref()
                .map(|value| value.as_str()),
            Some(id)
        );
        let Body::Admin(AdminMessage::ProjectError(error)) = &response.body else {
            panic!("atteso un projectError, ricevuto {:?}", response.body);
        };
        assert_eq!(error.code, ProjectErrorCode::Unavailable);
        // La risposta è un messaggio del contratto codificabile.
        encode(&response).expect("codificabile");
    }
}

/// Il «thread dell'hub» della prova: serve i lavori dell'amministrazione con
/// le funzioni vere, su un hub senza adapter aperto sul journal della radice,
/// e risponde.
fn servant(
    shared: platform::SharedRoot,
    log: Option<crate::diagnostics::events::EventLog>,
) -> (mpsc::Sender<manage::Job>, thread::JoinHandle<()>) {
    let (jobs, receiver) = mpsc::channel();
    let handle = thread::spawn(move || {
        let (journal, _) = crate::journal::Journal::open(shared.clone()).expect("journal");
        let mut hub = crate::hub::Hub::open(journal, Vec::new(), crate::hub::HubOptions::default())
            .expect("hub della prova");
        for job in receiver {
            match job {
                manage::Job::AddProject {
                    path,
                    label,
                    confirmed,
                    reply,
                } => {
                    let _ = reply.send(projects::serve_add_project(
                        &shared,
                        hub.journal_mut(),
                        log.as_ref(),
                        &path,
                        label.as_deref(),
                        confirmed,
                    ));
                }
                manage::Job::RemoveProject { project_id, reply } => {
                    let _ = reply.send(projects::serve_remove_project(
                        &shared,
                        hub.journal_mut(),
                        log.as_ref(),
                        &project_id,
                    ));
                }
                manage::Job::Revoke {
                    controller_id,
                    reply,
                } => {
                    let _ = reply.send(manage::serve_revoke(
                        &shared,
                        &controller_id,
                        hub.journal_mut(),
                    ));
                }
                manage::Job::SetGrants {
                    controller_id,
                    grants,
                    confirmed,
                    reply,
                } => {
                    let _ = reply.send(
                        manage::serve_set_grants(
                            &shared,
                            &mut hub,
                            &controller_id,
                            &grants,
                            confirmed,
                            log.as_ref(),
                        )
                        .result,
                    );
                }
                manage::Job::Rename {
                    controller_id,
                    name,
                    reply,
                } => {
                    let _ = reply.send(manage::serve_rename(
                        &shared,
                        &controller_id,
                        &name,
                        hub.journal_mut(),
                        log.as_ref(),
                    ));
                }
            }
        }
    });
    (jobs, handle)
}

/// Le cartelle di prova di una prova sui progetti: tolte quando finisce,
/// riuscita o no.
#[derive(Default)]
struct Folders(Vec<std::path::PathBuf>);

impl Folders {
    fn keep(&mut self, path: &std::path::Path) {
        self.0.push(path.to_path_buf());
    }
}

impl Drop for Folders {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

/// Una richiesta sui progetti e la risposta del canale.
fn ask(
    status: &Status,
    handle: &ResidentHandle,
    kind: MessageType,
    id: &str,
    body: AdminMessage,
) -> Message {
    let response = respond(
        status,
        handle,
        pairing_envelope(kind, id),
        Body::Admin(body),
    )
    .expect("risposta");
    encode(&response).expect("la risposta è codificabile");
    response
}

/// N7: con il collegamento al residente l'elenco si legge dalla radice e le
/// modifiche passano dal thread dell'hub con le funzioni della libreria:
/// l'aggiunta scritta e letta subito, la stessa cartella che non cambia nulla,
/// la conferma che manca e la cartella che non c'è a non scrivere, la
/// rimozione e la traccia `admin.changed` nel log del processo.
#[test]
fn project_requests_are_served_by_the_hub_thread_and_update_the_list() {
    use totum_contract::surface_a::{
        AddProject, ChannelSummary, ListLocalProjects, ProjectAdded, ProjectErrorCode,
        ProjectRemoved, RemoveProject,
    };

    let scratch = PairingScratch::new();
    let shared = scratch.shared();
    let service =
        crate::diagnostics::events::LogService::start(shared.clone(), std::time::UNIX_EPOCH)
            .expect("log avviato");
    let log = service.log();
    let (jobs, hub_thread) = servant(shared.clone(), Some(log.clone()));
    let handle = ResidentHandle::default();
    handle.attach_manage(manage::Link {
        shared: shared.clone(),
        jobs,
        channel: ChannelSummary::Off,
    });
    let status = Status::new(&identity::Identity::initial());

    // Le cartelle di prova sono sorelle della radice — dentro di essa un
    // oggetto estraneo la renderebbe inutilizzabile —, col nome della radice
    // e un suffisso, e la prova le toglie quando finisce.
    let name = scratch.0.file_name().expect("nome").to_string_lossy();
    let mut folders = Folders::default();
    let sibling = |suffix: &str| scratch.0.with_file_name(format!("{name}.{suffix}"));
    let folder = sibling("alpha");
    folders.keep(&folder);
    std::fs::create_dir(&folder).expect("cartella di prova");
    let canonical = folder.canonicalize().expect("canonica");
    let path = canonical.to_str().expect("percorso UTF-8").to_owned();
    let id = crate::administration::project_id_for(&path);

    // L'elenco vuoto, a revisione nulla: nessun documento.
    let listed = |id: &str| {
        let Body::Admin(AdminMessage::LocalProjectList(list)) = ask(
            &status,
            &handle,
            MessageType::ListLocalProjects,
            id,
            AdminMessage::ListLocalProjects(ListLocalProjects {}),
        )
        .body
        else {
            panic!("atteso un localProjectList");
        };
        list
    };
    let empty = listed("projects.empty");
    assert_eq!(empty.revision, 0);
    assert!(empty.projects.is_empty());
    assert!(!empty.truncated);

    // L'aggiunta, confermata: scritta e subito nell'elenco, col percorso —
    // che resta sul canale dell'account.
    let add = |folder: &str, label: Option<&str>, confirmed: bool, id: &str| {
        ask(
            &status,
            &handle,
            MessageType::AddProject,
            id,
            AdminMessage::AddProject(AddProject {
                path: folder.to_owned(),
                label: label.map(str::to_owned),
                confirmed,
            }),
        )
    };
    let Body::Admin(AdminMessage::ProjectAdded(added)) =
        add(&path, Some("Prova"), true, "projects.add").body
    else {
        panic!("atteso un projectAdded");
    };
    assert_eq!(
        added,
        ProjectAdded {
            project_id: id.clone(),
            changed: true,
            revision: 1,
        }
    );
    let list = listed("projects.after-add");
    assert_eq!(list.revision, 1);
    assert_eq!(list.projects.len(), 1);
    assert_eq!(list.projects[0].project_id, id);
    assert_eq!(list.projects[0].label, "Prova");
    assert_eq!(list.projects[0].path, path);

    // La stessa cartella: nulla cambia, nessuna conferma serve.
    let Body::Admin(AdminMessage::ProjectAdded(again)) =
        add(&path, None, false, "projects.again").body
    else {
        panic!("atteso un projectAdded");
    };
    assert!(!again.changed);
    assert_eq!(again.revision, 1);

    // Senza conferma una cartella nuova è rifiutata e nulla è scritto.
    let other = sibling("beta");
    folders.keep(&other);
    std::fs::create_dir(&other).expect("cartella di prova");
    let other_path = other.canonicalize().expect("canonica");
    let other_path = other_path.to_str().expect("percorso UTF-8");
    let refused = add(other_path, None, false, "projects.unconfirmed");
    let Body::Admin(AdminMessage::ProjectError(error)) = refused.body else {
        panic!("atteso un projectError, ricevuto {:?}", refused.body);
    };
    assert_eq!(error.code, ProjectErrorCode::ConfirmationRequired);
    assert_eq!(listed("projects.after-refusal").revision, 1);

    // Una cartella che non c'è è `invalidPayload`, col percorso indicato: è
    // quello del client, non uno della radice.
    let missing = sibling("missing");
    let refused = add(
        missing.to_str().expect("percorso UTF-8"),
        None,
        true,
        "projects.missing",
    );
    let Body::Admin(AdminMessage::ProjectError(error)) = refused.body else {
        panic!("atteso un projectError, ricevuto {:?}", refused.body);
    };
    assert_eq!(error.code, ProjectErrorCode::InvalidPayload);
    assert!(
        error.detail.contains("missing"),
        "il dettaglio nomina la cartella indicata: {}",
        error.detail
    );
    assert_eq!(listed("projects.after-missing").revision, 1);

    // Un identificativo fuori formato è rifiutato dalla libreria.
    let refused = ask(
        &status,
        &handle,
        MessageType::RemoveProject,
        "projects.malformed",
        AdminMessage::RemoveProject(RemoveProject {
            project_id: "prz.0123456789abcdef".to_owned(),
        }),
    );
    let Body::Admin(AdminMessage::ProjectError(error)) = refused.body else {
        panic!("atteso un projectError, ricevuto {:?}", refused.body);
    };
    assert_eq!(error.code, ProjectErrorCode::InvalidPayload);

    // La rimozione, senza conferma: l'elenco torna vuoto a revisione due, e
    // ripeterla non cambia nulla.
    let remove = |id: &str, request: &str| {
        ask(
            &status,
            &handle,
            MessageType::RemoveProject,
            request,
            AdminMessage::RemoveProject(RemoveProject {
                project_id: id.to_owned(),
            }),
        )
    };
    let Body::Admin(AdminMessage::ProjectRemoved(removed)) = remove(&id, "projects.remove").body
    else {
        panic!("atteso un projectRemoved");
    };
    assert_eq!(
        removed,
        ProjectRemoved {
            project_id: id.clone(),
            changed: true,
            revision: 2,
        }
    );
    let list = listed("projects.after-remove");
    assert_eq!(list.revision, 2);
    assert!(list.projects.is_empty());
    let Body::Admin(AdminMessage::ProjectRemoved(again)) =
        remove(&id, "projects.remove-again").body
    else {
        panic!("atteso un projectRemoved");
    };
    assert!(!again.changed);
    assert_eq!(again.revision, 2);

    // La traccia è quella della modifica a daemon fermo: `admin.changed` col
    // solo identificativo del progetto, scritta dal thread del log del
    // processo — la radice non si è aperta una seconda volta —, e mai il
    // percorso.
    assert!(log.flush(std::time::Duration::from_secs(30)));
    let records = log
        .read(500, totum_contract::surface_a::LogMinLevel::Info)
        .expect("log letto");
    let changes: Vec<_> = records
        .records
        .iter()
        .filter(|record| record.code == "admin.changed")
        .collect();
    assert_eq!(changes.len(), 2, "{:?}", records.records);
    assert!(
        changes
            .iter()
            .all(|record| record.project.as_deref() == Some(id.as_str())),
        "{:?}",
        records.records
    );
    let text =
        String::from_utf8(std::fs::read(scratch.0.join("daemon.log")).expect("log della radice"))
            .expect("log UTF-8");
    assert!(!text.contains(&path), "il percorso non è nel log:\n{text}");

    drop(handle);
    let _ = hub_thread.join();
    let _ = service.finish(
        crate::diagnostics::events::Event::Stopped,
        Instant::now() + Duration::from_secs(30),
    );
}

/// N7: un thread dell'hub che non c'è più, o che non risponde, dà i rifiuti
/// tipizzati — `unavailable` e `timeout` — invece di una chiusura muta o di
/// un'attesa senza fine.
#[test]
fn project_changes_refuse_when_the_hub_thread_is_gone_or_silent() {
    use totum_contract::surface_a::ProjectErrorCode;

    let scratch = PairingScratch::new();
    let shared = scratch.shared();
    let (jobs, receiver) = mpsc::channel();
    drop(receiver);
    let gone = manage::Link {
        shared: shared.clone(),
        jobs,
        channel: totum_contract::surface_a::ChannelSummary::Off,
    };
    let refusal =
        projects::request_add_project_within(&gone, "/projects/alpha", None, true, Duration::ZERO)
            .expect_err("nessun thread dell'hub");
    assert_eq!(refusal.code, ProjectErrorCode::Unavailable);
    let refusal =
        projects::request_remove_project_within(&gone, "prj.0123456789abcdef", Duration::ZERO)
            .expect_err("nessun thread dell'hub");
    assert_eq!(refusal.code, ProjectErrorCode::Unavailable);

    // Il thread c'è ma non serve la coda: scaduta l'attesa l'esito non è
    // noto, e lo dice il rifiuto.
    let (jobs, _silent) = mpsc::channel();
    let silent = manage::Link {
        shared,
        jobs,
        channel: totum_contract::surface_a::ChannelSummary::Off,
    };
    let refusal = projects::request_add_project_within(
        &silent,
        "/projects/alpha",
        None,
        true,
        Duration::from_millis(50),
    )
    .expect_err("nessuna risposta");
    assert_eq!(refusal.code, ProjectErrorCode::Timeout);
    let refusal = projects::request_remove_project_within(
        &silent,
        "prj.0123456789abcdef",
        Duration::from_millis(50),
    )
    .expect_err("nessuna risposta");
    assert_eq!(refusal.code, ProjectErrorCode::Timeout);
}

/// D16: con il log del processo collegato `readLog` legge i record dalla
/// radice con `limit` e `minLevel`, lo stato dichiara il log disponibile e
/// l'elenco che non entra in un messaggio perde i record più vecchi.
#[test]
fn read_log_serves_the_records_of_the_root_with_limit_and_level() {
    use super::{ResidentHandle, respond};
    use crate::diagnostics::events::{Change, Event, LogService};
    use totum_contract::surface_a::{LogLevel, LogSummary};

    let scratch = PairingScratch::new();
    let shared = scratch.shared();
    let service = LogService::start(shared.clone(), std::time::UNIX_EPOCH).expect("log avviato");
    let log = service.log();
    for event in [
        Event::Started,
        Event::ChannelListening,
        Event::AdapterStarted("reference".to_owned()),
        Event::AdapterReady("reference".to_owned()),
        Event::AdapterExited("reference".to_owned()),
        Event::AdapterBackoff("reference".to_owned()),
        Event::AdminChanged(Change::Policy),
    ] {
        log.record(event);
    }
    assert!(log.flush(std::time::Duration::from_secs(30)));
    let handle = ResidentHandle::default();
    handle.attach_log(Some(log.clone()));
    let status = Status::new(&identity::Identity::initial());

    let Body::Admin(AdminMessage::StatusReport(report)) = respond(
        &status,
        &handle,
        pairing_envelope(MessageType::GetStatus, "log.available"),
        Body::Admin(AdminMessage::GetStatus(totum_contract::GetStatus {})),
    )
    .expect("rapporto")
    .body
    else {
        panic!("atteso uno statusReport");
    };
    assert_eq!(report.log, Some(LogSummary::Available));

    let read = |id: &str,
                limit: Option<u32>,
                min_level: Option<totum_contract::surface_a::LogMinLevel>| {
        let Body::Admin(AdminMessage::LogRecords(records)) = respond(
            &status,
            &handle,
            pairing_envelope(MessageType::ReadLog, id),
            Body::Admin(AdminMessage::ReadLog(totum_contract::ReadLog {
                limit,
                min_level,
            })),
        )
        .unwrap_or_else(|| panic!("risposta a {id}"))
        .body
        else {
            panic!("atteso un logRecords per {id}");
        };
        records
    };

    // I predefiniti del contratto: 200 record e livello `info`.
    let all = read("log.all", None, None);
    assert!(!all.truncated);
    assert_eq!(
        all.records
            .iter()
            .map(|record| record.code.as_str())
            .collect::<Vec<_>>(),
        [
            "daemon.started",
            "channel.listening",
            "adapter.started",
            "adapter.ready",
            "adapter.exited",
            "adapter.backoff",
            "admin.changed",
        ]
    );
    assert_eq!(all.records[2].adapter.as_deref(), Some("reference"));
    assert_eq!(all.records[4].level, LogLevel::Warn);
    assert!(all.records[6].adapter.is_none() && all.records[6].controller.is_none());
    // La risposta è un messaggio del contratto codificabile.
    let response = respond(
        &status,
        &handle,
        pairing_envelope(MessageType::ReadLog, "log.encoded"),
        Body::Admin(AdminMessage::ReadLog(totum_contract::ReadLog::default())),
    )
    .expect("risposta");
    let text = encode(&response).expect("codificabile");
    assert!(text.len() <= 64 * 1024);
    assert!(text.contains(r#""type":"logRecords""#), "{text}");

    let last_two = read("log.two", Some(2), None);
    assert!(last_two.truncated);
    assert_eq!(
        last_two
            .records
            .iter()
            .map(|record| record.code.as_str())
            .collect::<Vec<_>>(),
        ["adapter.backoff", "admin.changed"]
    );
    let warnings = read(
        "log.warn",
        None,
        Some(totum_contract::surface_a::LogMinLevel::Warn),
    );
    assert!(!warnings.truncated);
    assert_eq!(
        warnings
            .records
            .iter()
            .map(|record| record.code.as_str())
            .collect::<Vec<_>>(),
        ["adapter.exited", "adapter.backoff"]
    );
    assert!(
        warnings
            .records
            .iter()
            .all(|record| record.level == LogLevel::Warn)
    );
    assert!(
        read(
            "log.error",
            None,
            Some(totum_contract::surface_a::LogMinLevel::Error)
        )
        .records
        .is_empty()
    );
    let _ = service.finish(
        Event::Stopped,
        std::time::Instant::now() + std::time::Duration::from_secs(30),
    );
}

/// D16: un elenco che non entra in un messaggio perde i record più vecchi e
/// lo dichiara; uno che ci sta resta com'è.
#[test]
fn a_log_list_that_does_not_fit_loses_the_oldest_records() {
    use crate::diagnostics::events::{self, fit};
    use totum_contract::limits::MAX_MESSAGE_BYTES;

    let record = |index: usize| totum_contract::surface_a::LogRecord {
        timestamp_ms: index as u64,
        level: totum_contract::surface_a::LogLevel::Info,
        code: "daemon.started".to_owned(),
        session: Some("s".repeat(120)),
        request: Some("r".repeat(120)),
        controller: None,
        adapter: None,
        project: None,
    };
    let large = totum_contract::surface_a::LogRecords {
        records: (0..500).map(record).collect(),
        truncated: false,
    };
    let fitted = fit(large);
    assert!(fitted.truncated);
    assert!(fitted.records.len() < 500);
    assert!(!fitted.records.is_empty());
    assert!(events::document(&fitted).expect("documento").len() <= MAX_MESSAGE_BYTES - 1024);
    // Restano gli ultimi: i tempi crescono fino all'ultimo letto.
    assert_eq!(
        fitted.records.last().map(|record| record.timestamp_ms),
        Some(499)
    );
    let small = totum_contract::surface_a::LogRecords {
        records: (0..3).map(record).collect(),
        truncated: false,
    };
    assert_eq!(fit(small.clone()), small);
}

/// AD-071: i permessi e il nome di un telefono passano dal thread dell'hub
/// con la stessa amministrazione di `totum controllers grants` e `totum
/// controllers rename` a daemon fermo. Un telefono appena associato è in
/// attesa e non ha nulla: il cambio confermato è scritto e subito nell'elenco,
/// ripeterlo non cambia nulla, una riduzione non chiede conferma, un
/// ampliamento senza conferma è `confirmationRequired` e non scrive, una
/// destinazione di sessione che il catalogo non ha è rifiutata **prima** della
/// scrittura, un telefono sconosciuto e il controller di prova sono rifiutati,
/// e la rinomina cambia il nome nell'elenco.
#[test]
fn controller_grants_and_names_are_served_by_the_hub_thread() {
    use totum_contract::surface_a::{
        ChannelSummary, ControllerErrorCode, ControllerGrantsSet, ControllerRenamed,
        ControllerViewState, ListControllers, SetControllerGrants,
    };
    use totum_contract::surface_b::{ControllerAction, RequestKind, RiskClass};

    let scratch = PairingScratch::new();
    let shared = scratch.shared();
    let id = "ab".repeat(16);
    let expiry = 4_102_444_800_000_u64;
    // Un telefono appena associato, in attesa del primo contatto e senza
    // permessi: la voce è quella che il commit del pairing scrive.
    {
        let (mut journal, _) = crate::journal::Journal::open(shared.clone()).expect("journal");
        crate::administration::Administration::open(&shared)
            .expect("amministrazione")
            .register_paired(
                &id,
                "Pixel 8",
                Some(&format!("02{}", "11".repeat(32))),
                &crate::controller_registry::ControllerGrants::none(),
                expiry,
                &mut journal,
            )
            .expect("voce del telefono");
    }
    let service =
        crate::diagnostics::events::LogService::start(shared.clone(), std::time::UNIX_EPOCH)
            .expect("log avviato");
    let log = service.log();
    let (jobs, hub_thread) = servant(shared.clone(), Some(log.clone()));
    let handle = ResidentHandle::default();
    handle.attach_manage(manage::Link {
        shared: shared.clone(),
        jobs,
        channel: ChannelSummary::Off,
    });
    let status = Status::new(&identity::Identity::initial());

    let set = |grants: &SetControllerGrants, request: &str| {
        ask(
            &status,
            &handle,
            MessageType::SetControllerGrants,
            request,
            AdminMessage::SetControllerGrants(grants.clone()),
        )
    };
    // Ciò che l'elenco dice del telefono.
    let listed = |request: &str| {
        let Body::Admin(AdminMessage::ControllerList(list)) = ask(
            &status,
            &handle,
            MessageType::ListControllers,
            request,
            AdminMessage::ListControllers(ListControllers {}),
        )
        .body
        else {
            panic!("atteso un controllerList");
        };
        let phone = list
            .controllers
            .iter()
            .find(|controller| controller.controller_id == id)
            .expect("il telefono nell'elenco")
            .clone();
        (phone, list.grant_revision)
    };
    let grants =
        |destinations: &[&str], kinds: &[RequestKind], actions: &[ControllerAction], confirmed| {
            SetControllerGrants {
                controller_id: id.clone(),
                grants: totum_contract::GrantSet {
                    max_class: RiskClass::High,
                    destinations: destinations
                        .iter()
                        .map(|value| (*value).to_owned())
                        .collect(),
                    kinds: kinds.to_vec(),
                    actions: actions.to_vec(),
                },
                confirmed,
            }
        };
    let both = [RequestKind::Approval, RequestKind::Input];

    // In attesa, senza permessi: la scadenza è quella del commit.
    let (phone, revision) = listed("grants.before");
    assert_eq!(phone.state, ControllerViewState::Pending);
    assert_eq!(phone.pending_expires_at_ms, Some(expiry));
    assert_eq!(
        (
            phone.max_class,
            phone.destinations.clone(),
            phone.kinds.clone(),
            phone.actions.clone()
        ),
        (RiskClass::High, vec![], vec![], vec![])
    );
    assert_eq!((phone.revision, revision), (1, 1));

    // L'ampliamento confermato — vedere tutto e rispondere —: scritto, e
    // subito nell'elenco; la voce resta in attesa con la sua scadenza.
    let full = grants(&["hub"], &both, &[], true);
    let Body::Admin(AdminMessage::ControllerGrantsSet(applied)) = set(&full, "grants.widen").body
    else {
        panic!("atteso un controllerGrantsSet");
    };
    assert_eq!(
        applied,
        ControllerGrantsSet {
            controller_id: id.clone(),
            changed: true,
            grant_revision: 2,
        }
    );
    let (phone, revision) = listed("grants.after-widen");
    assert_eq!(phone.state, ControllerViewState::Pending);
    assert_eq!(phone.pending_expires_at_ms, Some(expiry));
    assert_eq!(phone.destinations, vec!["hub".to_owned()]);
    assert_eq!(phone.kinds, both.to_vec());
    assert_eq!((phone.revision, revision), (2, 2));
    // Ripeterlo non cambia nulla.
    let Body::Admin(AdminMessage::ControllerGrantsSet(again)) = set(&full, "grants.again").body
    else {
        panic!("atteso un controllerGrantsSet");
    };
    assert!(!again.changed);
    assert_eq!(again.grant_revision, 2);

    // La riduzione — soltanto le approvazioni — non chiede conferma.
    let mut reduced = grants(&["hub"], &[RequestKind::Approval], &[], false);
    reduced.grants.max_class = RiskClass::Medium;
    let Body::Admin(AdminMessage::ControllerGrantsSet(reduced_applied)) =
        set(&reduced, "grants.reduce").body
    else {
        panic!("atteso un controllerGrantsSet");
    };
    assert!(reduced_applied.changed);
    assert_eq!(reduced_applied.grant_revision, 3);
    let (phone, _) = listed("grants.after-reduce");
    assert_eq!(phone.kinds, vec![RequestKind::Approval]);
    assert_eq!(phone.max_class, RiskClass::Medium);

    // L'ampliamento senza conferma — l'azione `startSession` — è rifiutato e
    // nulla è scritto.
    let mut widened = reduced.clone();
    widened.grants.actions = vec![ControllerAction::StartSession];
    let Body::Admin(AdminMessage::ControllerError(error)) =
        set(&widened, "grants.unconfirmed").body
    else {
        panic!("atteso un controllerError");
    };
    assert_eq!(error.code, ControllerErrorCode::ConfirmationRequired);
    let (phone, revision) = listed("grants.after-refusal");
    assert!(phone.actions.is_empty());
    assert_eq!((phone.revision, revision), (3, 3));

    // Con la conferma l'azione entra.
    widened.confirmed = true;
    let Body::Admin(AdminMessage::ControllerGrantsSet(with_action)) =
        set(&widened, "grants.action").body
    else {
        panic!("atteso un controllerGrantsSet");
    };
    assert!(with_action.changed);
    assert_eq!(
        listed("grants.after-action").0.actions,
        vec![ControllerAction::StartSession]
    );

    // Una destinazione di sessione che il catalogo non ha è rifiutata prima
    // della scrittura: l'hub non potrebbe applicarla.
    let mut dangling = widened.clone();
    dangling.grants.destinations = vec!["session:ses.0123456789abcdef".to_owned()];
    let Body::Admin(AdminMessage::ControllerError(error)) = set(&dangling, "grants.dangling").body
    else {
        panic!("atteso un controllerError");
    };
    assert_eq!(error.code, ControllerErrorCode::Internal);
    let (phone, revision) = listed("grants.after-dangling");
    assert_eq!(phone.destinations, vec!["hub".to_owned()]);
    assert_eq!((phone.revision, revision), (4, 4));

    // Un telefono che non c'è e il controller di prova sono rifiutati.
    let mut unknown = widened.clone();
    unknown.controller_id = "ff".repeat(16);
    let Body::Admin(AdminMessage::ControllerError(error)) = set(&unknown, "grants.unknown").body
    else {
        panic!("atteso un controllerError");
    };
    assert_eq!(error.code, ControllerErrorCode::UnknownController);
    let mut local = widened.clone();
    local.controller_id = crate::controller_registry::LOCAL_TEST_ID.to_owned();
    let Body::Admin(AdminMessage::ControllerError(error)) = set(&local, "grants.local-test").body
    else {
        panic!("atteso un controllerError");
    };
    assert_eq!(error.code, ControllerErrorCode::Unsupported);

    // La rinomina: il nome nuovo nell'elenco, la revisione avanzata, il
    // secondo nome identico non cambia nulla, un telefono che non c'è è
    // rifiutato e un nome fuori formato non supera il contratto.
    let Body::Admin(AdminMessage::ControllerRenamed(renamed)) = ask(
        &status,
        &handle,
        MessageType::RenameController,
        "rename.first",
        AdminMessage::RenameController(totum_contract::RenameController {
            controller_id: id.clone(),
            name: "Fabio's Pixel".to_owned(),
        }),
    )
    .body
    else {
        panic!("atteso un controllerRenamed");
    };
    assert_eq!(
        renamed,
        ControllerRenamed {
            controller_id: id.clone(),
            changed: true,
            grant_revision: 5,
        }
    );
    let (phone, _) = listed("rename.after");
    assert_eq!(phone.name, "Fabio's Pixel");
    let Body::Admin(AdminMessage::ControllerRenamed(same)) = ask(
        &status,
        &handle,
        MessageType::RenameController,
        "rename.same",
        AdminMessage::RenameController(totum_contract::RenameController {
            controller_id: id.clone(),
            name: " Fabio's Pixel ".to_owned(),
        }),
    )
    .body
    else {
        panic!("atteso un controllerRenamed");
    };
    assert!(!same.changed);
    assert_eq!(same.grant_revision, 5);
    let Body::Admin(AdminMessage::ControllerError(error)) = ask(
        &status,
        &handle,
        MessageType::RenameController,
        "rename.unknown",
        AdminMessage::RenameController(totum_contract::RenameController {
            controller_id: "ff".repeat(16),
            name: "Nessuno".to_owned(),
        }),
    )
    .body
    else {
        panic!("atteso un controllerError");
    };
    assert_eq!(error.code, ControllerErrorCode::UnknownController);

    drop(handle);
    hub_thread.join().expect("il thread dell'hub della prova");
}
