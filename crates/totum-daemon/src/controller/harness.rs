//! Attrezzatura e prove comuni dell'endpoint del controller sui tre sistemi
//! (M3.2, M3.3).
//!
//! Le prove che attraversano l'endpoint vero — listener, thread delle
//! connessioni e thread dell'hub — sono le stesse sul socket di dominio Unix e
//! sulla named pipe di Windows: il servizio di una connessione è uno solo
//! ([`super::connection`]) e qui si prova sui tre sistemi ciò che di esso
//! dipende dall'intreccio dei thread e dai canali con l'hub. Cambiano soltanto
//! il modo di aprire il listener ([`listening`]) e di collegarsi
//! ([`connect`]), che su Windows verifica anche il processo server.
//!
//! L'hub di prova ([`HubThread`]) serve le richieste dell'endpoint e fa girare
//! gli stream come il giro di `resident`: è lo stesso percorso che il daemon
//! esegue, dal trasporto al journal e ritorno. Quando si ferma, i canali in
//! uscita sono rilasciati con il servizio: è ciò che accade alle connessioni
//! quando l'hub si blocca.
//!
//! Ogni prova usa radici temporanee: sotto `/tmp`, con percorso breve per
//! `sun_path`, su macOS e Linux; sotto `target/`, possedute dall'account che
//! esegue, su Windows. Nessuna tocca il profilo reale.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use totum_contract::envelope::{ApiSurface, Envelope, MessageType};
use totum_contract::ids::{CommandId, CorrelationId, MessageId, RequestId, SessionId};
use totum_contract::message::{Body, ControllerMessage, Message};
use totum_contract::surface_b::{
    RequestDescriptor, RequestKind, RequestState, RequestUpdate, RiskBasis, RiskClass,
    StructuredAction,
};
use totum_contract::{ADMIN_SURFACE_VERSION, encode};

use crate::controller_registry::{self, ControllerGrants};
use crate::hub::{Hub, HubAdapter, HubOptions};
use crate::journal::Journal;
use crate::platform;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use crate::platform::SharedRoot;

use super::client::Client;
use super::lookup_message;
use super::{
    ControllerError, HEARTBEAT_INTERVAL, HubHandle, Listener, MAX_CONTROLLER_CONNECTIONS,
    REQUEST_BATCH, Service,
};

const DIGEST: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// Pazienza di una risposta che il server dà subito.
pub(super) const PROMPT: Duration = Duration::from_secs(5);

/// Numerazione dei nomi e delle radici di prova del processo.
static NAMES: AtomicU32 = AtomicU32::new(0);

pub(super) fn skip_if_elevated() -> bool {
    let elevated = platform::is_elevated().expect("rilevamento dell'elevazione");
    if elevated {
        eprintln!("prova saltata: esecuzione elevata");
    }
    elevated
}

/// Radice di prova temporanea.
pub(super) struct Scratch {
    path: PathBuf,
}

impl Scratch {
    pub(super) fn new() -> Self {
        let base = base();
        fs::create_dir_all(&base).expect("directory di prova");
        let path = base.join(format!(
            "{}-{}",
            std::process::id(),
            NAMES.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).expect("directory di prova");
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                .expect("permessi della directory di prova");
        }
        Scratch { path }
    }

    /// Il percorso della radice di prova, per le prove che aprono da sé lo
    /// stato.
    #[cfg(windows)]
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// Radice di stato di prova, verificata e bloccata.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn state(&self) -> SharedRoot {
        let verified = platform::prepare_root(&self.path.join("state")).expect("radice verificata");
        platform::lock(verified).expect("lock della radice").share()
    }

    /// Radice per il journal dell'hub di prova.
    fn journal_root(&self) -> PathBuf {
        self.path.join("journal")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Su macOS e Linux la base è breve e sotto `/tmp`, perché il percorso di
/// `controller.sock` deve stare entro `sun_path`; su Windows è l'albero di
/// lavoro posseduto dall'account che esegue.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn base() -> PathBuf {
    let base = PathBuf::from("/tmp/totum-controller-harness");
    fs::create_dir_all(&base).expect("directory di prova");
    base.canonicalize().expect("base canonica")
}

#[cfg(windows)]
fn base() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("target/controller-windows-tests")
}

/// Nome di pipe univoco per la prova, nello stesso namespace locale delle pipe
/// di Totum ma fuori dai nomi di prodotto: il nome per account è unico nel
/// sistema e un listener vive quanto il processo.
#[cfg(windows)]
pub(super) fn test_name(label: &str) -> std::ffi::OsString {
    std::ffi::OsString::from(format!(
        r"\\.\pipe\totum-test-controller-{}-{}-{label}",
        std::process::id(),
        NAMES.fetch_add(1, Ordering::Relaxed)
    ))
}

/// Endpoint del controller in ascolto sull'hub dato, con il listener vero.
pub(super) struct Listening {
    /// Indirizzo dell'endpoint: il percorso del socket o il nome della pipe.
    address: PathBuf,
    /// Il thread che serve l'endpoint: finché vive, l'endpoint resta in
    /// ascolto.
    _serving: thread::JoinHandle<()>,
    /// La radice bloccata che tiene il socket.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    _root: SharedRoot,
    _scratch: Scratch,
}

/// Avvia il listener vero — lo stesso che il daemon avvia — sull'hub dato.
pub(super) fn listening(hub: HubHandle) -> Listening {
    let scratch = Scratch::new();
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let root = scratch.state();
        let listener = Listener::bind(&root).expect("listener");
        let address = listener.endpoint_path().to_path_buf();
        let serving = thread::spawn(move || listener.serve(hub));
        Listening {
            address,
            _serving: serving,
            _root: root,
            _scratch: scratch,
        }
    }
    #[cfg(windows)]
    {
        let listener = Listener::bind_test_name(&test_name("endpoint")).expect("listener");
        let address = listener.endpoint_path().to_path_buf();
        let serving = listener.start(hub).expect("servizio dell'endpoint avviato");
        Listening {
            address,
            _serving: serving,
            _scratch: scratch,
        }
    }
}

impl Listening {
    pub(super) fn address(&self) -> &Path {
        &self.address
    }
}

/// Un documento `requestUpdate` per lo stream, con l'identificativo dato.
fn update(id: &str) -> Message {
    Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            MessageId::new(id).expect("identificatore"),
            MessageType::RequestUpdate,
        ),
        body: Body::Controller(ControllerMessage::RequestUpdate(RequestUpdate {
            request: RequestDescriptor {
                request_id: RequestId::new(id).expect("richiesta"),
                session_id: SessionId::new("totum.session.1").expect("sessione"),
                session_revision: 1,
                kind: RequestKind::Approval,
                action: StructuredAction {
                    description: "Run the synthetic test command".to_owned(),
                    digest: DIGEST.parse().expect("impronta"),
                },
                explanation: None,
                expires_at_unix_ms: None,
                risk: RiskClass::High,
                risk_basis: RiskBasis::Absent,
                reported_risk: None,
            },
            state: RequestState::Pending,
            revision: 1,
        })),
    }
}

/// Hub aperto su un journal con `documents` `requestUpdate` nello stream e il
/// controller di prova registrato con i suoi grant.
fn hub_with(root: &Path, documents: usize) -> Hub {
    let verified = platform::prepare_root(root).expect("radice verificata");
    let locked = platform::lock(verified).expect("lock della radice");
    let (mut journal, _) = Journal::open(locked.share()).expect("journal aperto");
    for index in 0..documents {
        let id = format!("evt.{index}");
        let payload = encode(&update(&id)).expect("documento codificabile");
        crate::streaming::publish(
            &mut journal,
            &crate::streaming::StreamEvent {
                event_id: crate::streaming::StreamEventId::new(&id).expect("identificativo"),
                destination: crate::streaming::Destination::hub(),
                project: None,
                payload,
            },
        )
        .expect("evento pubblicato");
    }
    let mut hub =
        Hub::open(journal, Vec::<HubAdapter>::new(), HubOptions::default()).expect("hub aperto");
    hub.register_controller(
        controller_registry::LOCAL_TEST_ID,
        ControllerGrants::local_test(),
    )
    .expect("controller registrato");
    hub
}

/// Il thread dell'hub di prova: serve le richieste dell'endpoint e fa girare
/// gli stream, come il giro di `resident`, finché non è fermato. Quando
/// termina, i canali in uscita sono rilasciati con il servizio.
pub(super) struct HubThread {
    handle: HubHandle,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    _scratch: Scratch,
}

impl HubThread {
    /// Apre l'hub e ne avvia il thread: ritorna soltanto quando l'hub è pronto
    /// a servire, così il tempo delle prove non comprende la scrittura del
    /// journal.
    pub(super) fn new(documents: usize) -> Self {
        let scratch = Scratch::new();
        let (sender, receiver) = mpsc::sync_channel(REQUEST_BATCH);
        let stop = Arc::new(AtomicBool::new(false));
        let (ready, is_ready) = mpsc::channel();
        let thread = {
            let stop = Arc::clone(&stop);
            let root = scratch.journal_root();
            thread::spawn(move || {
                let mut hub = hub_with(&root, documents);
                let mut service = Service::new(controller_registry::LOCAL_TEST_ID);
                let _ = ready.send(());
                while !stop.load(Ordering::Acquire) {
                    match receiver.recv_timeout(Duration::from_millis(20)) {
                        Ok(request) => {
                            let _ = service.serve(&mut hub, request, Instant::now());
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                    let _ = service.poll(&mut hub, Instant::now());
                }
                // Il servizio prima dell'hub: i canali in uscita si chiudono
                // mentre l'hub è ancora integro.
                drop(service);
                drop(hub);
            })
        };
        is_ready
            .recv_timeout(Duration::from_secs(120))
            .expect("hub di prova pronto");
        Self {
            handle: HubHandle::new(sender),
            stop,
            thread: Some(thread),
            _scratch: scratch,
        }
    }

    pub(super) fn handle(&self) -> HubHandle {
        self.handle.clone()
    }

    /// Ferma il thread e attende che abbia rilasciato i canali in uscita.
    pub(super) fn halt(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for HubThread {
    fn drop(&mut self) {
        self.halt();
    }
}

/// Il processo della prova, al posto del daemon atteso.
#[cfg(windows)]
pub(super) fn this_process() -> PathBuf {
    std::env::current_exe().expect("percorso della prova")
}

/// Si collega all'endpoint di prova con il client vero.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn connect(endpoint: &Path) -> Result<Client, ControllerError> {
    Client::connect(endpoint)
}

/// Si collega all'endpoint di prova verificando che il processo server sia
/// quello della prova.
#[cfg(windows)]
pub(super) fn connect(endpoint: &Path) -> Result<Client, ControllerError> {
    Client::connect_at(endpoint, &this_process())
}

/// Come [`connect`], riprovando finché il listener non ha una connessione
/// libera: un'istanza appena scollegata può non essere ancora tornata in
/// ascolto e una connessione appena chiusa non ha ancora liberato lo slot.
pub(super) fn connect_when_served(endpoint: &Path, what: &str) -> Client {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match connect(endpoint) {
            Ok(client) => return client,
            Err(ControllerError::Connect { .. }) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(error) => panic!("{what}: {error}"),
        }
    }
}

/// Collega un client, apre lo stream e attende la parte finale dello snapshot:
/// la connessione è servita.
pub(super) fn opened_client(endpoint: &Path, what: &str) -> Client {
    let mut client = connect_when_served(endpoint, what);
    client
        .open(None)
        .unwrap_or_else(|error| panic!("{what}: streamOpen: {error}"));
    snapshot(&mut client, what);
    client
}

/// Legge le parti dello snapshot fino alla finale e restituisce quante erano.
pub(super) fn snapshot(client: &mut Client, what: &str) -> usize {
    let mut parts = 0;
    loop {
        match client.receive(Some(PROMPT)) {
            Ok(message) => match &message.body {
                Body::Controller(ControllerMessage::StreamSnapshot(part)) => {
                    parts += 1;
                    if part.is_final {
                        assert!(part.cursor.is_some(), "{what}: {part:?}");
                        return parts;
                    }
                }
                other => panic!("{what}: attesa una parte di snapshot: {other:?}"),
            },
            Err(error) => panic!("{what}: snapshot non ricevuto: {error}"),
        }
    }
}

/// Una consultazione, valida per il contratto ma fuori conversazione come
/// primo messaggio.
pub(super) fn lookup() -> Message {
    lookup_message(&CommandId::new("cmd-1").expect("comando")).expect("consultazione valida")
}

/// Correlazione attesa del primo `streamOpen` del client della prova.
pub(super) fn first_open_id() -> String {
    format!("totum.cli.open.{}.1", std::process::id())
}

/// Correlazione attesa di un messaggio dell'hub.
pub(super) fn correlation(message: &Message) -> Option<String> {
    message
        .envelope
        .correlation_id
        .as_ref()
        .map(CorrelationId::as_str)
        .map(str::to_owned)
}

/// Attende la chiusura della connessione entro la pazienza: il client legge
/// il fine connessione, senza risposta.
pub(super) fn assert_closed(client: &mut Client, what: &str) {
    let outcome = client.receive(Some(PROMPT));
    assert!(
        matches!(outcome, Err(ControllerError::Closed)),
        "{what}: {outcome:?}"
    );
}

#[test]
fn without_a_hub_every_connection_is_closed_after_its_first_message() {
    if skip_if_elevated() {
        return;
    }
    let (sender, receiver) = mpsc::sync_channel(REQUEST_BATCH);
    drop(receiver);
    let endpoint = listening(HubHandle::new(sender));

    // È l'endpoint di un daemon il cui hub si è bloccato: la connessione si
    // chiude dopo il primo messaggio, senza risposta.
    for _ in 0..3 {
        let mut client = connect_when_served(endpoint.address(), "collegato");
        client.open(None).expect("streamOpen inviato");
        assert_closed(
            &mut client,
            "senza hub la connessione si chiude dopo il primo messaggio",
        );
    }

    // Un primo messaggio fuori conversazione chiude allo stesso modo.
    let mut client = connect_when_served(endpoint.address(), "collegato");
    client.send(&lookup()).expect("consultazione scritta");
    assert_closed(
        &mut client,
        "un primo messaggio fuori conversazione chiude la connessione",
    );
}

#[test]
fn the_hub_serves_a_correlated_snapshot_a_heartbeat_and_refuses_a_second_open() {
    if skip_if_elevated() {
        return;
    }
    // Quaranta eventi: due parti, tutte correlate allo `streamOpen`.
    let mut hub = HubThread::new(40);
    let endpoint = listening(hub.handle());
    let mut client = connect_when_served(endpoint.address(), "collegato");
    client.open(None).expect("streamOpen inviato");
    let open_id = first_open_id();
    let mut parts = 0;
    let cursor = loop {
        let message = client.receive(Some(PROMPT)).expect("messaggio");
        assert_eq!(correlation(&message), Some(open_id.clone()), "{message:?}");
        if let Body::Controller(ControllerMessage::StreamSnapshot(part)) = &message.body
            && let Some(cursor) = &part.cursor
        {
            parts += 1;
            assert!(part.is_final, "il cursore è solo nella parte finale");
            break cursor.clone();
        }
        assert!(
            matches!(
                &message.body,
                Body::Controller(ControllerMessage::StreamSnapshot(_))
            ),
            "attesa una parte di snapshot: {message:?}"
        );
        parts += 1;
    };
    assert_eq!(parts, 2, "quaranta documenti in due parti");

    // Il battito arriva mentre il server attende la lettura sulla stessa
    // connessione: la scrittura non aspetta la lettura.
    let beat = client
        .receive(Some(HEARTBEAT_INTERVAL + PROMPT))
        .expect("battito");
    assert_eq!(correlation(&beat), None, "{beat:?}");
    match &beat.body {
        Body::Controller(ControllerMessage::Heartbeat(beat)) => {
            assert_eq!(beat.cursor, Some(cursor), "il battito ripete il cursore");
            assert!(beat.up_to_date);
        }
        other => panic!("atteso un battito: {other:?}"),
    }

    // Un secondo `streamOpen` mentre lo stream è aperto chiude la connessione:
    // l'hub rilascia il canale in uscita, è il thread che scrive a chiudere e
    // la chiusura deve svegliare il thread che legge.
    client
        .open(Some("c00000000000ffff"))
        .expect("secondo streamOpen inviato");
    assert_closed(&mut client, "il secondo streamOpen chiude la connessione");

    // Una connessione nuova con un primo messaggio fuori conversazione è
    // chiusa senza risposta, e lo slot serve poi una connessione valida.
    let mut stranger = connect_when_served(endpoint.address(), "seconda connessione");
    stranger.send(&lookup()).expect("consultazione scritta");
    assert_closed(
        &mut stranger,
        "la consultazione senza stream chiude la connessione",
    );
    drop(stranger);
    let again = opened_client(endpoint.address(), "connessione dopo la violazione");
    drop(again);
    hub.halt();
}

#[test]
fn the_connection_limit_is_the_number_of_slots_and_a_hub_that_ends_frees_them() {
    if skip_if_elevated() {
        return;
    }
    let mut hub = HubThread::new(0);
    let endpoint = listening(hub.handle());
    let address = endpoint.address();

    let mut held = Vec::new();
    for index in 0..MAX_CONTROLLER_CONNECTIONS {
        held.push(opened_client(address, &format!("connessione {index}")));
    }
    // Oltre il limite la connessione non è servita: chiusa senza risposta o
    // rifiutata dall'apertura. Mai uno snapshot.
    match connect(address) {
        Err(ControllerError::Connect { .. }) => {}
        Err(other) => panic!("attesa una connessione rifiutata, osservato {other:?}"),
        Ok(mut extra) => {
            let outcome = extra.open(None).and_then(|()| extra.receive(Some(PROMPT)));
            assert!(
                matches!(
                    outcome,
                    Err(ControllerError::Closed | ControllerError::Connect { .. })
                ),
                "una connessione oltre il limite non è servita: {outcome:?}"
            );
        }
    }

    // L'hub termina: i canali in uscita si chiudono e con loro le connessioni,
    // anche quelle con una lettura in attesa e senza scadenza. Chiude il
    // thread che scrive, mentre quello che legge attende.
    //
    // Il tempo si misura dalla fine del thread dell'hub, non dalla richiesta
    // che lo ferma: l'arresto dell'hub comprende la chiusura durabile del
    // journal, un'operazione di I/O la cui latenza su un runner condiviso non
    // è prevedibile — nel run 50051343191 l'attesa complessiva ha superato i
    // quattro secondi — mentre la prova misura che nessuna connessione
    // sopravviva all'hub fino alla pazienza.
    hub.halt();
    let started = Instant::now();
    for client in held.iter_mut() {
        assert_closed(
            client,
            "la chiusura dal lato dell'hub interrompe la lettura in attesa",
        );
    }
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "la chiusura interrompe la lettura invece di attendere la pazienza: {:?}",
        started.elapsed()
    );
    drop(held);

    // Gli slot tornano liberi: senza hub una connessione nuova è chiusa dopo
    // il primo messaggio.
    let mut client = connect_when_served(address, "slot liberato");
    client.open(None).expect("streamOpen inviato");
    assert_closed(&mut client, "senza hub la connessione nuova si chiude");
}
