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
    let response = status.report(&request).expect("risposta costruita");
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
