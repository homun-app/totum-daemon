//! Prove di unità del canale amministrativo: framing, rami di rifiuto
//! dell'account e contenuto della risposta.
//!
//! I due rifiuti per account vengono provati su ingressi costruiti: creare due
//! UID reali richiede privilegi e appartiene all'harness TB-08. La verifica
//! nativa dello stesso account è coperta dalle prove d'integrazione con binari
//! reali, che parlano al daemon vero.

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::{Duration, Instant};

use totum_contract::{
    ADMIN_SURFACE_VERSION, AdminMessage, ApiSurface, Body, DecodeError, Envelope, IdentityState,
    MessageId, MessageType, decode, encode,
};

use super::client::require_server_account;
use super::frame::{read_document, write_document};
use super::server::require_same_account;
use super::{AdminError, EXCHANGE_TIMEOUT, Status};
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
    let response = status.report(&request, None).expect("risposta costruita");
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
        OpenPairing, PairingConfirm, PairingPhase, PairingReason, PairingStatus,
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

    let response = respond(
        &status,
        &handle,
        pairing_envelope(MessageType::OpenPairing, "pair.again"),
        Body::Admin(AdminMessage::OpenPairing(OpenPairing {})),
    )
    .expect("rifiuto disponibile");
    let Body::Admin(AdminMessage::PairingError(error)) = &response.body else {
        panic!("atteso un pairingError");
    };
    assert_eq!(error.code, PairingReason::AlreadyOpen);

    // La conferma in fase di ascolto è `wrongPhase`.
    let response = respond(
        &status,
        &handle,
        pairing_envelope(MessageType::PairingConfirm, "pair.confirm"),
        Body::Admin(AdminMessage::PairingConfirm(PairingConfirm {
            pairing_id: opened.pairing_id.clone(),
            accepted: true,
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
}
