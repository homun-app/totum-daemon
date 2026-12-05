//! Prove della named pipe del controller su Windows (M3.3): ciò che è proprio
//! della pipe e dell'account.
//!
//! Le prove che attraversano l'endpoint vero con un hub — chiusura senza hub,
//! snapshot correlato e battito, limite delle connessioni, hub che termina —
//! sono comuni ai tre sistemi e stanno in [`super::super::harness`]. Qui
//! restano il nome per account, il client e il server finti sulla pipe,
//! la verifica del processo server, l'impersonazione e il consumatore lento,
//! che non dipende da quanta memoria tengano i buffer della pipe.
//!
//! Il nome per account è unico nel sistema, e un listener vive quanto il
//! processo: le prove che tengono aperta una pipe usano quindi un nome di
//! prova univoco, con la stessa DACL dell'account che esegue. Il nome vero è
//! provato soltanto dove non resta aperto. Ogni prova usa una radice
//! temporanea sotto `target/`: nessuna tocca il profilo reale. Con un solo
//! account disponibile, il rifiuto di un client estraneo è provato confrontando
//! il SID impersonato con quello atteso, non con due account reali (TB-08).

use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use totum_contract::envelope::{ApiSurface, Envelope, MessageType};
use totum_contract::ids::CorrelationId;
use totum_contract::message::{Body, ControllerMessage, Message};
use totum_contract::surface_b::{StreamCursor, StreamOpen, StreamSnapshot};
use totum_contract::{ADMIN_SURFACE_VERSION, decode, encode};

use crate::admin::pipe::Pipe;
use crate::admin::{
    AdminError, EndpointKind, Lead, PipeEndpoint, authenticate_client, frame, is_impersonating,
};
use crate::controller::client::Client;
use crate::controller::{ControllerError, Exit, WRITE_TIMEOUT, controller_endpoint};
use crate::platform;

use super::super::harness::{
    self, HubThread, PROMPT, assert_closed, connect, connect_when_served, lookup, opened_client,
    skip_if_elevated, snapshot, test_name,
};
use super::Listener;

/// Il nome per account è uno: le prove che lo usano si escludono.
static REAL_NAME: Mutex<()> = Mutex::new(());

#[test]
fn the_pipe_is_named_after_the_account_and_its_name_is_exclusive() {
    if skip_if_elevated() {
        return;
    }
    let _guard = REAL_NAME.lock().unwrap_or_else(PoisonError::into_inner);
    let scratch = harness::Scratch::new();
    let verified = platform::prepare_root(&scratch.path().join("root")).expect("radice verificata");
    let root = platform::lock(verified).expect("lock della radice").share();
    let listener = Listener::bind(&root).expect("pipe del controller aperta");
    let endpoint = controller_endpoint().expect("nome dell'endpoint");
    assert_eq!(
        listener.endpoint_path(),
        endpoint.as_path(),
        "il listener ascolta il nome che il client scopre"
    );
    let text = endpoint.to_string_lossy().into_owned();
    assert!(
        text.starts_with(EndpointKind::Controller.pipe_prefix()),
        "{text}"
    );
    assert!(
        !text.starts_with(EndpointKind::Admin.pipe_prefix()),
        "i due endpoint non condividono il nome: {text}"
    );
    match Listener::bind(&root) {
        Err(AdminError::PipeOccupied { endpoint: other }) => assert_eq!(other, endpoint),
        other => panic!("atteso PipeOccupied, osservato {other:?}"),
    }
    drop(listener);
    // Rilasciata la prima istanza, il nome torna libero: non lascia nulla.
    match Listener::bind(&root) {
        Ok(reopened) => drop(reopened),
        Err(AdminError::PipeOccupied { .. }) => {
            std::thread::sleep(Duration::from_millis(200));
            drop(Listener::bind(&root).expect("nome rilasciato"));
        }
        Err(other) => panic!("riapertura fallita: {other}"),
    }
}

/// Cosa fa il server finto dopo aver letto il primo frame.
enum Reply {
    /// Risponde subito con una parte finale di snapshot.
    Snapshot,
    /// Tace per un po', poi risponde con una parte finale di snapshot.
    Late(Duration),
    /// Non risponde e resta connesso finché il client non chiude.
    Mute,
    /// Chiude subito la connessione.
    Drop,
}

/// Server finto su un nome di prova, senza hub: una istanza attende una
/// connessione, legge il primo frame e risponde come indicato. Il processo
/// server è quello della prova, che il client verifica contro
/// [`this_process`]. Il nome della pipe va al chiamante, i frame letti al
/// canale.
fn fake_server(reply: Reply) -> (PathBuf, mpsc::Receiver<Message>) {
    let endpoint = PipeEndpoint::bind_test_name(test_name("fake"), 1).expect("pipe di prova");
    let name = endpoint.path().to_path_buf();
    let pipes = endpoint.instances().expect("istanze");
    let (sent, seen) = mpsc::channel();
    thread::spawn(move || {
        let pipe = pipes.into_iter().next().expect("una istanza");
        if pipe.connect().is_err() {
            return;
        }
        let Ok(Lead::Byte(first)) = frame::await_first_byte(&pipe, Some(PROMPT)) else {
            return;
        };
        let deadline = Instant::now() + PROMPT;
        let length = match frame::read_header_after(&pipe, first, deadline) {
            Ok(length) => length,
            Err(_) => return,
        };
        let document = match frame::read_body(&pipe, length, deadline) {
            Ok(document) => document,
            Err(_) => return,
        };
        let request = match decode(&document) {
            Ok(request) => request,
            Err(_) => return,
        };
        let correlation = CorrelationId::new(request.envelope.message_id.as_str())
            .expect("correlazione dello streamOpen");
        if sent.send(request).is_err() {
            return;
        }
        let delay = match reply {
            Reply::Drop => return,
            Reply::Mute => PROMPT,
            Reply::Snapshot => Duration::ZERO,
            Reply::Late(delay) => delay,
        };
        thread::sleep(delay);
        let snapshot = Message {
            envelope: Envelope {
                correlation_id: Some(correlation),
                ..Envelope::new(
                    ApiSurface::Controller,
                    ADMIN_SURFACE_VERSION,
                    totum_contract::ids::MessageId::new("totum.snapshot.1")
                        .expect("identificatore"),
                    MessageType::StreamSnapshot,
                )
            },
            body: Body::Controller(ControllerMessage::StreamSnapshot(StreamSnapshot {
                events: Vec::new(),
                is_final: true,
                cursor: Some(StreamCursor::new("c0000000000000001").expect("cursore")),
            })),
        };
        let text = encode(&snapshot).expect("snapshot codificabile");
        let _ = frame::write_document(&pipe, text.as_bytes(), Instant::now() + PROMPT);
        // La connessione resta aperta finché il client non ha letto.
        thread::sleep(Duration::from_millis(300));
    });
    (name, seen)
}

#[test]
fn a_client_opens_a_stream_and_receives_the_correlated_snapshot() {
    let (name, seen) = fake_server(Reply::Snapshot);
    let mut client = connect(&name).expect("collegato");
    client.open(None).expect("streamOpen inviato");
    let request = seen.recv_timeout(PROMPT).expect("richiesta al server");
    assert_eq!(request.message_type(), MessageType::StreamOpen);
    let Body::Controller(ControllerMessage::StreamOpen(open)) = &request.body else {
        panic!("atteso uno streamOpen: {request:?}");
    };
    assert!(open.cursor.is_none());
    let open_id = format!("totum.cli.open.{}.1", std::process::id());
    assert_eq!(request.envelope.message_id.as_str(), open_id);

    let message = client.receive(Some(PROMPT)).expect("snapshot ricevuto");
    assert_eq!(message.message_type(), MessageType::StreamSnapshot);
    assert_eq!(
        message
            .envelope
            .correlation_id
            .as_ref()
            .map(CorrelationId::as_str),
        Some(open_id.as_str())
    );
    client.close();
}

#[test]
fn silence_leaves_the_connection_open_and_consumes_nothing() {
    let (name, _seen) = fake_server(Reply::Late(Duration::from_millis(400)));
    let mut client = connect(&name).expect("collegato");
    client.open(None).expect("streamOpen inviato");
    let started = Instant::now();
    let silent = client.receive(Some(Duration::from_millis(50)));
    assert!(matches!(silent, Err(ControllerError::Silent)), "{silent:?}");
    assert!(
        started.elapsed() < Duration::from_millis(400),
        "{:?}",
        started.elapsed()
    );
    // La connessione è intatta: la risposta in ritardo arriva.
    let message = client
        .receive(Some(PROMPT))
        .expect("snapshot ricevuto dopo il silenzio");
    assert_eq!(message.message_type(), MessageType::StreamSnapshot);
    client.close();
}

#[test]
fn a_closed_connection_and_an_absent_pipe_are_distinct_diagnoses() {
    let (name, _seen) = fake_server(Reply::Drop);
    let mut client = connect(&name).expect("collegato");
    client.open(None).expect("streamOpen inviato");
    assert_closed(&mut client, "il server ha chiuso");
    drop(client);

    // Un nome che nessuno ha creato è un endpoint assente: uscita 3 e la
    // diagnosi nomina `local-test`, con e senza la verifica del processo
    // server.
    let absent = PathBuf::from(test_name("absent"));
    match connect(&absent) {
        Err(ControllerError::EndpointAbsent { endpoint }) => assert_eq!(endpoint, absent),
        other => panic!("atteso EndpointAbsent, osservato {other:?}"),
    }
    let absent_error = Client::connect(&absent).expect_err("endpoint assente");
    assert_eq!(absent_error.exit(), Exit::Unreachable, "{absent_error}");
    assert!(
        absent_error.to_string().contains("local-test"),
        "{absent_error}"
    );
}

#[test]
fn a_server_that_is_not_the_daemon_is_unreachable_and_receives_nothing() {
    let (name, seen) = fake_server(Reply::Mute);
    match Client::connect(&name) {
        Err(error @ ControllerError::UnverifiedServer { .. }) => {
            assert_eq!(error.exit(), Exit::Unreachable, "{error}");
            assert!(error.to_string().contains("non verificato"), "{error}");
        }
        other => panic!("atteso UnverifiedServer, osservato {other:?}"),
    }
    // Il client rifiuta prima di inviare: il server non riceve alcun frame e
    // vede chiudere la connessione.
    assert!(
        matches!(
            seen.recv_timeout(PROMPT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ),
        "nessun messaggio è partito"
    );
}

/// Il server impersona il client dopo l'inizio del primo frame e confronta il
/// SID: con il SID dell'account la verifica passa, con un SID atteso diverso è
/// rifiutata e nomina entrambi. In entrambi i casi la revoca segue, e il thread
/// che serve non resta impersonato.
///
/// Il server segue lo stesso ordine del servizio — primo byte, prefisso,
/// verifica, corpo — e legge il frame del client fino in fondo prima di
/// lasciare l'istanza: su Windows una scrittura sovrapposta può concludersi
/// soltanto quando l'altro capo l'ha letta, e un server che chiudesse l'istanza
/// a metà frame farebbe fallire la scrittura del client con un fine pipe, come
/// `os error 109` nella prima esecuzione in CI. Così la scrittura del client
/// non è in corsa con la chiusura dell'istanza.
#[test]
fn the_server_impersonates_the_client_after_the_first_byte_and_compares_the_sid() {
    let sid = platform::current_user_sid().expect("SID del processo");
    let endpoint =
        PipeEndpoint::bind_test_name(test_name("impersonate"), 1).expect("pipe di prova");
    let name = endpoint.path().to_path_buf();
    let pipes = endpoint.instances().expect("istanze");
    let (sent, seen) = mpsc::channel();
    let expected = sid.clone();
    thread::spawn(move || {
        let pipe = pipes.into_iter().next().expect("una istanza");
        if pipe.connect().is_err() {
            return;
        }
        // Lo stesso ordine del servizio: primo byte, prefisso, verifica, corpo.
        let deadline = Instant::now() + PROMPT;
        let Ok(Lead::Byte(first)) = frame::await_first_byte(&pipe, Some(PROMPT)) else {
            return;
        };
        let Ok(length) = frame::read_header_after(&pipe, first, deadline) else {
            return;
        };
        let own = authenticate_client(&pipe, &expected).map_err(|error| error.to_string());
        let reverted = !is_impersonating();
        let foreign = match authenticate_client(&pipe, "S-1-5-18") {
            Err(AdminError::ForeignClientSid { expected, actual }) => (expected, actual),
            other => panic!("atteso ForeignClientSid, osservato {other:?}"),
        };
        let reverted_again = !is_impersonating();
        // Il corpo si legge dopo la verifica, prima di lasciare l'istanza.
        let _ = frame::read_body(&pipe, length, deadline);
        let _ = sent.send((own, reverted, foreign, reverted_again));
    });

    // Un client grezzo, senza verifica del server: basta un frame perché il
    // server abbia un messaggio letto da cui impersonare.
    let client = Pipe::open(name.as_os_str()).expect("client collegato");
    let lookup = lookup();
    frame::write_document(
        &client,
        encode(&lookup).expect("codificabile").as_bytes(),
        Instant::now() + PROMPT,
    )
    .expect("frame scritto");
    let (own, reverted, foreign, reverted_again) =
        seen.recv_timeout(PROMPT).expect("verifica del server");
    assert_eq!(own, Ok(()), "il SID dell'account che esegue è accettato");
    assert!(
        reverted,
        "dopo la verifica riuscita il thread non impersona più il client"
    );
    assert_eq!(foreign.0, "S-1-5-18");
    assert_eq!(foreign.1.as_deref(), Some(sid.as_str()));
    assert!(
        reverted_again,
        "dopo il rifiuto il thread non impersona più il client"
    );
}

/// Un consumatore che non legge è disconnesso alla scadenza di scrittura
/// mentre l'hub serve un altro client per intero, e la sua istanza torna libera.
///
/// La prova non presuppone né quanta memoria tengano i buffer della pipe né
/// quando una scrittura su di essi si conclude: il client lento non legge un
/// byte finché la connessione non risulta chiusa, perché un byte letto
/// libererebbe il buffer e potrebbe far passare lo snapshot prima della
/// scadenza. Prima della scadenza la connessione deve essere ancora aperta; la
/// connessione si osserva senza leggere.
#[test]
fn a_slow_consumer_is_disconnected_at_the_write_timeout_and_the_hub_keeps_serving() {
    if skip_if_elevated() {
        return;
    }
    // Trecento documenti, circa 118 KiB in dieci parti: per un consumatore
    // che non legge, più di quanto la pipe possa trattenere con qualunque
    // dimensione effettiva dei suoi buffer.
    let mut hub = HubThread::new(300);
    let name = test_name("slow");
    let listener = Listener::bind_test_name(&name).expect("listener");
    let address = PathBuf::from(&name);
    let _serving = listener.start(hub.handle()).expect("servizio avviato");

    // Il client lento apre lo stream e da quel momento non legge più.
    let slow = Pipe::open(OsStr::new(&name)).expect("client lento collegato");
    let opened = Instant::now();
    let stream_open = Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            totum_contract::ids::MessageId::new("slow.open").expect("identificativo"),
            MessageType::StreamOpen,
        ),
        body: Body::Controller(ControllerMessage::StreamOpen(StreamOpen { cursor: None })),
    };
    frame::write_document(
        &slow,
        encode(&stream_open)
            .expect("streamOpen codificabile")
            .as_bytes(),
        Instant::now() + PROMPT,
    )
    .expect("streamOpen scritto");

    // Un client che legge riceve tutto il suo snapshot mentre quello lento
    // tiene la propria istanza: il thread dell'hub non è bloccato.
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut reader = connect_when_served(&address, "lettore collegato");
    reader.open(None).expect("streamOpen inviato");
    let parts = snapshot(&mut reader, "lettore");
    assert_eq!(parts, 10, "trecento documenti in dieci parti");
    assert!(
        Instant::now() < deadline,
        "l'hub serve anche accanto a un consumatore lento: {:?}",
        opened.elapsed()
    );

    // Nessun frame può scadere prima di `WRITE_TIMEOUT` da quando lo stream è
    // stato aperto: fino a subito prima di quell'istante la connessione lenta
    // è ancora aperta. Si osserva senza leggere.
    let expires = opened + WRITE_TIMEOUT;
    while Instant::now() < expires - Duration::from_secs(1) {
        assert!(
            slow.is_connected(),
            "la connessione lenta è chiusa prima della scadenza di scrittura, a {:?}",
            opened.elapsed()
        );
        thread::sleep(Duration::from_millis(50));
    }

    // Alla scadenza la connessione è chiusa dal lato del daemon: la si attende
    // senza leggere e poi la prima lettura la trova. Se l'osservazione senza
    // lettura non riesce a vederla, la lettura arriva comunque un secondo dopo
    // la scadenza del primo frame.
    let by = expires + Duration::from_secs(1);
    while slow.is_connected() && Instant::now() < by {
        thread::sleep(Duration::from_millis(20));
    }
    let mut drained = 0;
    loop {
        match frame::await_first_byte(&slow, Some(PROMPT)) {
            Ok(Lead::Byte(_)) => drained += 1,
            Ok(Lead::Closed) => break,
            Ok(Lead::Silent) => panic!(
                "la connessione lenta non è chiusa dopo la scadenza di scrittura, a {:?}; byte letti: {drained}",
                opened.elapsed()
            ),
            Err(error) => panic!("lettura del client lento: {error}"),
        }
    }
    let elapsed = opened.elapsed();
    assert!(
        elapsed >= WRITE_TIMEOUT,
        "la chiusura segue la scadenza di scrittura: {elapsed:?}, byte letti {drained}"
    );
    assert!(
        elapsed < WRITE_TIMEOUT + PROMPT,
        "la chiusura segue subito la scadenza di scrittura: {elapsed:?}, byte letti {drained}"
    );
    drop(slow);

    // L'istanza del client lento torna libera e l'hub serve ancora.
    let again = opened_client(&address, "connessione dopo il client lento");
    drop(again);
    hub.halt();
}
