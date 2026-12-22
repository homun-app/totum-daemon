//! Prove di unità del backend Windows: nome, DACL, istanze e verifica del
//! processo server.
//!
//! Le prove che creano la pipe derivata dal SID sono serializzate da un mutex:
//! il nome è globale per account e due prove concorrenti colliderebbero. Qui
//! si prova il solo nome amministrativo; il nome dell'endpoint del controller,
//! globale come questo, è provato dal modulo `controller` con il proprio
//! mutex.
//!
//! Le prove del servizio vero — il listener, i suoi thread e il ciclo di una
//! connessione — stanno su nomi di prova univoci: il listener resta attivo
//! fino alla fine del processo e non può usare il nome per account.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use totum_contract::frame::HEADER_BYTES;
use totum_contract::{
    ADMIN_SURFACE_VERSION, AdminMessage, Body, CorrelationId, Envelope, IdentityState, Message,
    MessageType, StatusReport, decode, encode,
};
use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows_sys::Win32::Security::Authorization::SE_KERNEL_OBJECT;
use windows_sys::Win32::Storage::FileSystem as fs;
use windows_sys::Win32::System::Pipes::GetNamedPipeInfo;

use crate::admin::protocol;
use crate::admin::{EXCHANGE_TIMEOUT, EndpointKind, Lead, MAX_CONNECTIONS};
use crate::platform;

use super::AdminError;
use super::client::query_status_at;
use super::endpoint::PipeEndpoint;
use super::frame;
use super::name;
use super::pipe::{self, Pipe};
use super::security::PipeSecurity;
use super::server::Listener;

static PIPE_LOCK: Mutex<()> = Mutex::new(());

/// Pazienza di una risposta che il server dà subito.
const PATIENCE: Duration = Duration::from_secs(5);
/// Attesa prima di rileggere lo stato di una pipe.
const POLL: Duration = Duration::from_millis(10);
/// Ritardo con cui un client legge la risposta: in questo tempo il server ha
/// già scritto e, se non attendesse la chiusura, avrebbe già scollegato
/// l'istanza.
const LATE: Duration = Duration::from_millis(500);
/// Quanto prima della scadenza dello scambio un'istanza deve essere ancora
/// occupata da un client che non chiude.
const ALMOST: Duration = Duration::from_secs(1);

/// Numerazione dei nomi di prova del processo.
static NAMES: AtomicU32 = AtomicU32::new(0);

fn derived() -> (String, std::ffi::OsString, PipeSecurity) {
    let sid = platform::current_user_sid().expect("SID del processo leggibile");
    let name = name::pipe_name(EndpointKind::Admin, &sid).expect("nome della pipe");
    let security = PipeSecurity::new(&sid).expect("descrittore della pipe");
    (sid, name, security)
}

#[test]
fn the_first_instance_is_exclusive_and_the_dacl_admits_only_the_user() {
    let _guard = PIPE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (sid, name, security) = derived();

    let first = Pipe::create(&name, true, &security.attributes(), MAX_CONNECTIONS)
        .expect("prima istanza creata");

    let info =
        platform::SecurityInfo::read_object(first.raw(), Path::new("<pipe>"), SE_KERNEL_OBJECT)
            .expect("DACL della pipe leggibile");
    assert!(info.protected, "la DACL deve essere protetta");
    assert!(!info.dacl.is_null(), "la DACL deve esistere");
    let mut info_size: windows_sys::Win32::Security::ACL_SIZE_INFORMATION =
        // SAFETY: la struttura è composta da soli interi.
        unsafe { std::mem::zeroed() };
    // SAFETY: la DACL proviene da una lettura valida e il buffer ha la
    // dimensione che `AclSizeInformation` richiede.
    assert_ne!(
        unsafe {
            windows_sys::Win32::Security::GetAclInformation(
                info.dacl,
                (&raw mut info_size).cast(),
                std::mem::size_of::<windows_sys::Win32::Security::ACL_SIZE_INFORMATION>() as u32,
                windows_sys::Win32::Security::AclSizeInformation,
            )
        },
        0
    );
    assert_eq!(info_size.AceCount, 1, "un solo controllo di accesso");
    let mut entry = std::ptr::null_mut();
    // SAFETY: la DACL ha una voce e l'indice è valido.
    assert_ne!(
        unsafe { windows_sys::Win32::Security::GetAce(info.dacl, 0, &mut entry) },
        0
    );
    // SAFETY: la voce è di tipo accesso consentito, letto dalla DACL.
    let allowed = unsafe { &*entry.cast::<windows_sys::Win32::Security::ACCESS_ALLOWED_ACE>() };
    assert_eq!(allowed.Mask, fs::FILE_ALL_ACCESS);
    let trustee = platform::sid_to_string(
        std::ptr::addr_of!(allowed.SidStart)
            .cast::<std::ffi::c_void>()
            .cast_mut(),
    )
    .expect("SID della voce leggibile");
    assert_eq!(trustee, sid);
    let owner = platform::sid_to_string(info.owner).expect("proprietario leggibile");
    assert_eq!(owner, sid);

    match Pipe::create(&name, true, &security.attributes(), MAX_CONNECTIONS) {
        Ok(_) => panic!("una seconda prima istanza non deve essere ammessa"),
        Err(error) => assert_eq!(error.raw_os_error(), Some(ERROR_ACCESS_DENIED as i32)),
    }

    let second = Pipe::create(&name, false, &security.attributes(), MAX_CONNECTIONS)
        .expect("seconda istanza");
    drop(second);
    drop(first);
}

/// Un nome aperto è esclusivo e cede esattamente le istanze del suo limite,
/// una sola volta.
#[test]
fn an_endpoint_is_exclusive_and_yields_as_many_instances_as_its_limit() {
    let _guard = PIPE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let endpoint = PipeEndpoint::bind(EndpointKind::Admin, MAX_CONNECTIONS).expect("pipe aperta");
    assert_eq!(
        endpoint.sid(),
        platform::current_user_sid().expect("SID del processo"),
        "il SID è quello del token del processo"
    );
    let text = endpoint.path().to_string_lossy().into_owned();
    assert!(
        text.starts_with(EndpointKind::Admin.pipe_prefix()),
        "{text}"
    );

    match PipeEndpoint::bind(EndpointKind::Admin, MAX_CONNECTIONS) {
        Err(AdminError::PipeOccupied { endpoint: other }) => assert_eq!(other, endpoint.path()),
        other => panic!("atteso PipeOccupied, osservato {other:?}"),
    }

    let pipes = endpoint.instances().expect("istanze create");
    assert_eq!(pipes.len(), MAX_CONNECTIONS);
    assert!(
        matches!(endpoint.instances(), Err(AdminError::PipeCreate { .. })),
        "la prima istanza si cede una sola volta"
    );
    drop(pipes);

    // Rilasciate le istanze, il nome torna libero: la stessa apertura riesce.
    drop(endpoint);
    let again = PipeEndpoint::bind(EndpointKind::Admin, MAX_CONNECTIONS);
    match again {
        Ok(reopened) => drop(reopened),
        Err(AdminError::PipeOccupied { .. }) => {
            // La chiusura degli handle è asincrona rispetto al kernel: può
            // servire un istante perché il nome sparisca.
            std::thread::sleep(std::time::Duration::from_millis(200));
            PipeEndpoint::bind(EndpointKind::Admin, MAX_CONNECTIONS).expect("nome rilasciato");
        }
        other => panic!("riapertura fallita: {other:?}"),
    }
}

/// Ogni istanza riserva per ciascun senso almeno un frame del limite massimo
/// del contratto: quanto un consumatore che non legge può ricevere prima che
/// una scrittura si blocchi non dipende dalla dimensione predefinita del
/// sistema. Il sistema può arrotondare la dimensione richiesta, per eccesso o
/// al suo tetto: la prova chiede almeno il limite dei documenti.
#[test]
fn an_instance_reserves_a_maximum_frame_in_each_buffer() {
    let _guard = PIPE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_sid, name, security) = derived();
    let first = Pipe::create(&name, true, &security.attributes(), MAX_CONNECTIONS)
        .expect("prima istanza creata");

    let mut mode = 0u32;
    let mut outgoing = 0u32;
    let mut incoming = 0u32;
    let mut instances = 0u32;
    // SAFETY: l'handle è un'istanza appena creata e aperta in lettura e
    // scrittura; i puntatori indicano variabili vive per la durata della
    // chiamata.
    let read = unsafe {
        GetNamedPipeInfo(
            first.raw(),
            &mut mode,
            &mut outgoing,
            &mut incoming,
            &mut instances,
        )
    };
    assert_ne!(
        read,
        0,
        "GetNamedPipeInfo: {}",
        std::io::Error::last_os_error()
    );
    assert_eq!(
        pipe::BUFFER_BYTES as usize,
        totum_contract::MAX_MESSAGE_BYTES + totum_contract::frame::HEADER_BYTES,
        "l'istanza chiede un frame del limite massimo, prefisso compreso"
    );
    let expected = totum_contract::MAX_MESSAGE_BYTES as u32;
    assert!(
        outgoing >= expected && incoming >= expected,
        "in uscita {outgoing} byte, in ingresso {incoming} byte, attesi almeno {expected}"
    );
    assert_eq!(
        instances as usize, MAX_CONNECTIONS,
        "l'istanza dichiara il tetto del nome"
    );
}

/// Server di prova: risponde con un `statusReport` correlato.
fn respond(pipe: Pipe) {
    let deadline = std::time::Instant::now() + crate::admin::EXCHANGE_TIMEOUT;
    let Ok(document) = super::frame::read_document(&pipe, deadline) else {
        return;
    };
    let Ok(request) = decode(&document) else {
        return;
    };
    let Message { envelope, .. } = request;
    let correlation = CorrelationId::new(envelope.message_id.as_str()).expect("correlazione");
    let mut response_envelope = Envelope::new(
        envelope.surface,
        ADMIN_SURFACE_VERSION,
        envelope.message_id.clone(),
        MessageType::StatusReport,
    );
    response_envelope.correlation_id = Some(correlation);
    let response = Message {
        envelope: response_envelope,
        body: Body::Admin(AdminMessage::StatusReport(StatusReport {
            hub_version: "test".to_owned(),
            identity: IdentityState::NotInitialized,
            hub: None,
            channel: None,
            log: None,
            build_id: None,
        })),
    };
    let text = encode(&response).expect("risposta codificabile");
    let _ = super::frame::write_document(&pipe, text.as_bytes(), deadline);
}

#[test]
fn a_matching_server_is_verified_and_answers() {
    let _guard = PIPE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_sid, name, security) = derived();
    let endpoint = std::path::PathBuf::from(&name);
    let first =
        Pipe::create(&name, true, &security.attributes(), MAX_CONNECTIONS).expect("prima istanza");
    let second = Pipe::create(&name, false, &security.attributes(), MAX_CONNECTIONS)
        .expect("seconda istanza");

    let helper = thread::spawn(move || {
        first.connect().expect("connessione del client");
        respond(first);
    });

    let expected = std::env::current_exe().expect("percorso del test");
    let report = query_status_at(&endpoint, &expected).expect("server verificato risponde");
    assert_eq!(report.hub_version, "test");
    helper.join().expect("server di prova");
    drop(second);
}

#[test]
fn a_server_with_another_executable_is_refused() {
    let _guard = PIPE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_sid, name, security) = derived();
    let endpoint = std::path::PathBuf::from(&name);
    let first =
        Pipe::create(&name, true, &security.attributes(), MAX_CONNECTIONS).expect("prima istanza");
    let second = Pipe::create(&name, false, &security.attributes(), MAX_CONNECTIONS)
        .expect("seconda istanza");

    let helper = thread::spawn(move || {
        // Il client rifiuta prima di inviare: la connessione si chiude.
        let _ = first.connect();
    });

    let expected = std::env::current_exe()
        .expect("percorso del test")
        .with_file_name("totum-daemon.exe");
    match query_status_at(&endpoint, &expected) {
        Err(super::AdminError::UnverifiedServer { .. }) => {}
        other => panic!("atteso UnverifiedServer, osservato {other:?}"),
    }
    helper.join().expect("server di prova");
    drop(second);
}

// --- il servizio vero -------------------------------------------------------

/// Nome di pipe univoco per la prova, nello stesso namespace locale delle pipe
/// di Totum ma fuori dai nomi di prodotto: il nome per account è unico nel
/// sistema e un listener vive quanto il processo.
fn test_name(label: &str) -> OsString {
    OsString::from(format!(
        r"\\.\pipe\totum-test-admin-{}-{}-{label}",
        std::process::id(),
        NAMES.fetch_add(1, Ordering::Relaxed)
    ))
}

/// Listener amministrativo vero su un nome di prova — gli stessi thread e lo
/// stesso ciclo di una connessione del daemon — con il numero di istanze
/// indicato. Il servizio risponde con la versione del crate, quella di questo
/// processo.
fn admin_listener(label: &str, instances: usize) -> (OsString, PathBuf) {
    let name = test_name(label);
    let listener = Listener::bind_test_name(&name, instances).expect("listener di prova");
    let path = listener.endpoint_path().to_path_buf();
    listener
        .start()
        .expect("istanze del listener di prova avviate");
    (name, path)
}

/// Apre un client grezzo sul nome, senza verifica del server: attende che
/// un'istanza sia in ascolto.
fn open_client(name: &OsStr) -> Pipe {
    let deadline = Instant::now() + PATIENCE;
    loop {
        match Pipe::open(name) {
            Ok(client) => return client,
            Err(_) if Instant::now() < deadline => thread::sleep(POLL),
            Err(error) => {
                panic!("client non collegato a {}: {error}", name.to_string_lossy())
            }
        }
    }
}

/// Scrive una richiesta `getStatus` sul client e la restituisce, per verificarne
/// la correlazione nella risposta.
fn ask(client: &Pipe) -> Message {
    let request = protocol::request().expect("richiesta di stato");
    frame::write_document(
        client,
        encode(&request).expect("richiesta codificabile").as_bytes(),
        Instant::now() + PATIENCE,
    )
    .expect("richiesta scritta");
    request
}

/// Attende che l'altro capo abbia scritto almeno `bytes` che nessuno ha letto,
/// senza consumarli.
fn wait_pending(client: &Pipe, bytes: u32) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        match client.pending_bytes() {
            Some(pending) if pending >= bytes => return,
            // L'istanza non è più connessa all'altro capo: la risposta è
            // stata scartata, o non è mai arrivata.
            None => {
                panic!("l'istanza è stata scollegata prima che il client leggesse la risposta")
            }
            Some(_) if Instant::now() < deadline => thread::sleep(POLL),
            Some(pending) => panic!("risposta non arrivata entro {PATIENCE:?}: {pending} byte"),
        }
    }
}

/// Interroga il listener come la CLI — verifica del processo server compresa —
/// finché non è servito.
fn served(path: &Path) -> StatusReport {
    let expected = std::env::current_exe().expect("percorso della prova");
    let deadline = Instant::now() + PATIENCE;
    loop {
        match query_status_at(path, &expected) {
            Ok(report) => return report,
            Err(_) if Instant::now() < deadline => thread::sleep(POLL),
            Err(error) => panic!("il listener non serve un client valido: {error}"),
        }
    }
}

/// La risposta resta nella pipe finché il client non l'ha letta.
///
/// Una scrittura conclude appena la risposta è nel buffer dell'istanza, e
/// `DisconnectNamedPipe` — con cui il ciclo rimette l'istanza in ascolto —
/// scarta i dati non letti: nel run 47527384926 ogni interrogazione del daemon
/// riceveva «frame troncato». Ora il ciclo attende la chiusura del client. Un
/// client che legge con ritardo riceve la risposta intera, e appena chiude
/// l'istanza torna libera, prima della scadenza dello scambio.
#[test]
fn a_response_is_kept_until_the_client_closes() {
    let (name, path) = admin_listener("late", 1);
    let client = open_client(&name);
    let request = ask(&client);
    let asked = Instant::now();

    // La risposta è scritta e nessuno l'ha letta.
    wait_pending(&client, HEADER_BYTES as u32);
    thread::sleep(LATE);
    assert!(
        client.is_connected(),
        "l'istanza resta connessa finché il client non ha chiuso"
    );

    let document = frame::read_document(&client, asked + PATIENCE)
        .expect("la risposta letta con ritardo arriva intera");
    let report = protocol::interpret(&document, &request.envelope)
        .expect("risposta decodificabile e correlata alla richiesta");
    assert_eq!(report.hub_version, env!("CARGO_PKG_VERSION"));

    // Appena il client chiude l'istanza torna libera: un altro client è servito
    // subito, non alla scadenza dello scambio.
    drop(client);
    served(&path);
    assert!(
        Instant::now() < asked + EXCHANGE_TIMEOUT - ALMOST,
        "l'istanza torna libera alla chiusura del client, non alla scadenza dello scambio"
    );
}

/// L'attesa della chiusura non supera la scadenza dello scambio: un client che
/// non legge la risposta e non chiude tiene l'istanza fino a
/// `EXCHANGE_TIMEOUT` e non oltre, e da lì un client valido è servito.
#[test]
fn a_client_that_never_closes_frees_the_instance_at_the_exchange_deadline() {
    let (name, path) = admin_listener("stalled", 1);
    let stalled = open_client(&name);
    ask(&stalled);
    let asked = Instant::now();

    // Fino a subito prima della scadenza l'unica istanza resta occupata dalla
    // risposta che il client non ha letto. Che cosa veda un client che la trova
    // connessa è dichiarato aperto in `docs/windows-pipe.md`: la prova lo
    // registra, senza asserirlo.
    let expected = std::env::current_exe().expect("percorso della prova");
    while Instant::now() < asked + EXCHANGE_TIMEOUT - ALMOST {
        thread::sleep(POLL);
    }
    match query_status_at(&path, &expected) {
        Err(error) => eprintln!("un client che trova l'unica istanza connessa riceve: {error}"),
        Ok(report) => panic!("l'istanza è liberata prima della scadenza dello scambio: {report:?}"),
    }

    // Alla scadenza il client che non ha chiuso è sciolto e l'istanza serve.
    assert_eq!(served(&path).hub_version, env!("CARGO_PKG_VERSION"));
    drop(stalled);
}

/// `await_departure` si conclude sulla chiusura del client o sulla scadenza —
/// mai prima, nemmeno su un byte nuovo, perché la risposta scritta deve poter
/// essere letta — e una scadenza già passata non diventa un'attesa senza
/// limite, come sarebbe in `await_first_byte` una pazienza nulla.
#[test]
fn departure_waits_for_the_close_or_the_deadline() {
    let name = test_name("departure");
    let endpoint = PipeEndpoint::bind_test_name(name.clone(), 1).expect("pipe di prova");
    let pipes = endpoint.instances().expect("istanze");
    let (sent, seen) = mpsc::channel();
    let (go, turns) = mpsc::channel();
    thread::spawn(move || {
        let pipe = pipes.into_iter().next().expect("una istanza");
        pipe.connect().expect("connessione del client");
        let passed = frame::await_departure(&pipe, Instant::now());
        sent.send(passed).expect("esito consegnato");
        // L'attesa con scadenza breve parte quando la prova comincia a
        // misurare, non prima: il tempo osservato non dipende dalla
        // schedulazione dei due thread.
        turns.recv_timeout(PATIENCE).expect("via");
        let silent = frame::await_departure(&pipe, Instant::now() + Duration::from_millis(200));
        sent.send(silent).expect("esito consegnato");
        let closed = frame::await_departure(&pipe, Instant::now() + PATIENCE);
        sent.send(closed).expect("esito consegnato");
    });
    let client = open_client(&name);

    // Scadenza già passata: nulla da attendere.
    assert_eq!(seen.recv_timeout(PATIENCE), Ok(Lead::Silent));

    // Client collegato e muto: l'attesa dura fino alla scadenza. L'attesa è
    // di 200 millisecondi: i millisecondi dell'attesa sono troncati e la prova
    // chiede con margine che non sia finita prima.
    let waited = Instant::now();
    go.send(()).expect("via");
    assert_eq!(seen.recv_timeout(PATIENCE), Ok(Lead::Silent));
    assert!(
        waited.elapsed() >= Duration::from_millis(150),
        "un client muto è atteso fino alla scadenza: {:?}",
        waited.elapsed()
    );

    // Un byte del client non conclude l'attesa: nessun esito arriva.
    client
        .write_all(&[0x7f], Instant::now() + PATIENCE)
        .expect("byte scritto");
    assert_eq!(
        seen.recv_timeout(LATE),
        Err(mpsc::RecvTimeoutError::Timeout),
        "un byte del client non interrompe l'attesa della sua chiusura"
    );

    // La chiusura sì: l'esito arriva subito, non alla scadenza.
    drop(client);
    let waited = Instant::now();
    assert_eq!(seen.recv_timeout(PATIENCE), Ok(Lead::Closed));
    assert!(
        waited.elapsed() < PATIENCE - ALMOST,
        "la chiusura del client non attende la scadenza: {:?}",
        waited.elapsed()
    );
}

/// Un client che scrive una seconda richiesta sulla stessa connessione riceve
/// comunque la prima risposta — la connessione ne serve una sola —, poi
/// chiude e l'istanza torna libera.
#[test]
fn a_client_that_writes_twice_still_receives_its_response() {
    let (name, path) = admin_listener("twice", 1);
    let client = open_client(&name);
    let request = ask(&client);
    let again = encode(&request).expect("richiesta codificabile");
    frame::write_document(&client, again.as_bytes(), Instant::now() + PATIENCE)
        .expect("seconda richiesta scritta");
    let asked = Instant::now();

    wait_pending(&client, HEADER_BYTES as u32);
    thread::sleep(LATE);
    let document = frame::read_document(&client, asked + PATIENCE)
        .expect("la risposta alla prima richiesta arriva intera");
    let report = protocol::interpret(&document, &request.envelope)
        .expect("risposta decodificabile e correlata alla prima richiesta");
    assert_eq!(report.hub_version, env!("CARGO_PKG_VERSION"));

    // La seconda richiesta non ha risposta: il client chiude e l'istanza è
    // libera prima della scadenza dello scambio.
    drop(client);
    served(&path);
    assert!(
        Instant::now() < asked + EXCHANGE_TIMEOUT - ALMOST,
        "l'istanza torna libera alla chiusura del client, non alla scadenza dello scambio"
    );
}
