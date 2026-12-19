//! Adapter di riferimento sintetico (D6).
//!
//! Il processo parla la superficie C su standard input e standard output, con
//! la stessa cornice bounded del canale amministrativo: quattro byte
//! big-endian di lunghezza, poi un documento JSON del contratto.
//!
//! Non contatta alcun agente, non legge credenziali, non apre socket e non usa
//! l'ambiente ereditato. L'unico file che tocca è il marcatore della modalità
//! `exit-once`. Gli identificatori, i runtime, i progetti e le sessioni sono
//! fixture deterministiche: due esecuzioni della stessa conversazione restano
//! due sessioni distinte.
//!
//! Le modalità di guasto servono soltanto alle prove di D6 e non sono opzioni
//! del daemon di produzione. La modalità predefinita è `normal`. In
//! `ignore-shutdown` l'adapter ignora il messaggio di arresto e, dal D15, anche
//! la fine dello standard input che l'host chiude subito dopo: resta vivo
//! finché l'host non lo termina. Le modalità
//! `requests`, `local-decision` e `stray-request` servono alle prove di M2.1 e
//! M2.2: l'adapter segnala le richieste del runtime con `requestRaised`;
//! soltanto in `local-decision` chiude nel terminale quella di `sess.one` con
//! `requestResolved`, e soltanto in `stray-request` la richiesta di `sess.one`
//! riguarda una sessione che la discovery non dichiara. Due modalità servono
//! alle prove supplementari dell'hub di M2.2: in `no-attach-event` il
//! collegamento non produce alcun evento, così le sessioni restano alla
//! revisione zero della discovery; `failed-delivery` è identica a `requests`,
//! ma il runtime rifiuta con `operationRejected` la prima decisione consegnata
//! a ogni sessione e applica le successive. `stray-event-on-operation` serve
//! alle prove supplementari dell'hub di M2.3: è identica a `requests`, ma prima
//! di rispondere a un'operazione invia un evento di sessione per `sess.ghost`,
//! che la discovery non dichiara; l'host lo rifiuta e mette fine alla
//! generazione durante la consegna. La modalità `exit-once <marcatore>`
//! serve alle prove di M2.3 sulla perdita dell'adapter: se il file marcatore
//! non esiste lo crea, si comporta come `normal` e termina con codice zero
//! 300 ms dopo aver risposto al primo ping; se il marcatore esiste si comporta
//! come `normal`. Con lo stesso programma la prima generazione si perde e la
//! seconda resta in esecuzione.
//!
//! Le modalità `late-prepared` e `late-prepared-silent` servono alle prove di
//! M5.1: la discovery dichiara una sola sessione, `sess.late`, che prima del
//! collegamento non può ricevere né decidere approvazioni e lo dichiara in
//! `unavailableCapabilities`; al collegamento l'adapter la porta in `approval`
//! con un evento e, soltanto in `late-prepared`, manda all'hub un
//! `discoveryHint`. Da allora ogni discovery la dichiara pronta, e subito dopo
//! il primo risultato che lo fa l'adapter invia una richiesta di approvazione,
//! una sola volta per processo. Altre due modalità servono alle prove
//! supplementari dell'hub e del supervisore: in `hint-before-pong` l'adapter
//! manda tre avvisi prima di ogni pong e ogni discovery successiva alla prima
//! cambia il catalogo — un adapter che avvisa senza sosta —; `hint-on-operation`
//! è identica a `requests`, ma prima di rispondere a un'operazione manda un
//! avviso per una sessione che la discovery non dichiara. Anche queste non
//! sono opzioni del daemon di produzione.
//!
//! La modalità `declared <prodotto> <superficie>` generalizza `foreign-product`
//! per M7.1: l'hello dichiara i due identificatori ricevuti come argomenti e
//! per il resto il processo si comporta come `normal`. Serve alla prova
//! dell'avvio residente di un adapter di prodotto con `adapters.json` schema 2,
//! senza un adapter di prodotto pubblico: gli argomenti arrivano dal file.
//!
//! La modalità `start [registro]` serve alle prove di N3 (AD-059): l'hello e i
//! runtime dichiarano `startTask` e la discovery è quella di `normal`, ma
//! l'adapter risponde a un `sessionStart`. Il comportamento dipende dalla
//! cartella dell'operazione, riconosciuta dal nome dell'ultima cartella di
//! `cwd` — perché l'identificativo di progetto dell'elenco locale è `prj.…` e
//! non può essere scelto dalla prova: una cartella `proj.alpha`, o qualunque
//! altra, riesce — accetta e conclude `started` con una sessione nuova in
//! `working`, che al collegamento chiede un'approvazione —; `proj.refuse`
//! risponde `operationRejected`; `proj.fail` conclude `failed` senza sessione;
//! `proj.stray` conclude `started` nominando un altro progetto; `proj.slow`
//! accetta e non conclude mai; `proj.uncertain` conclude con esito incerto;
//! `proj.crash` accetta e poi esce. Con un registro, l'adapter vi scrive ogni
//! `sessionStart` ricevuto, un documento per riga: è il secondo file che
//! tocca, e serve alla prova per confrontare il `cwd` con quello dell'elenco
//! senza che l'hub lo conservi.
//!
//! Dal M3.3 la modalità si può dichiarare anche col nome dell'eseguibile:
//! `totum-reference-adapter-<modalità>` (con o senza `.exe`) è la modalità
//! indicata, `totum-reference-adapter` senza suffisso è la predefinita e un
//! suffisso sconosciuto è un errore. Serve a Windows, dove l'adapter non può
//! essere avvolto in uno script che passi la modalità come argomento: il
//! daemon avvia infatti il programma di `adapters.json` senza argomenti. Un
//! argomento esplicito prevale sul nome.

use std::collections::BTreeSet;
use std::error::Error;
use std::fs::OpenOptions;
use std::io::{self, StdinLock, StdoutLock, Write};
use std::path::Path;
use std::process;
use std::time::Duration;

use totum_contract::envelope::{ApiSurface, Envelope, MessageType};
use totum_contract::error::{ErrorCode, ProtocolError};
use totum_contract::frame::{read_frame, write_frame};
use totum_contract::ids::{
    AdapterInstanceId, CapabilityId, ConversationId, ExecutionId, MessageId, OperationId,
    ProductId, ProjectId, RequestId, RuntimeInstanceId, SessionId, TechnicalSurfaceId,
};

use totum_contract::message::{AdapterMessage, AdminMessage, Body, Message};
use totum_contract::surface_a::GetStatus;
use totum_contract::surface_b::{ActionDigest, RequestKind, RiskClass, StructuredAction};
use totum_contract::surface_c::{
    AdapterHello, Attach, CompletionReason, ConversationRef, Discover, DiscoveryHint,
    DiscoveryResult, ExecutionRef, Operation, OperationAccepted, OperationBody, OperationOutcome,
    OperationRejected, OperationResult, Pong, ProjectDescriptor, RequestRaised, RequestResolution,
    RequestResolved, RuntimeInstance, RuntimeState, SessionDescriptor, SessionEvent,
    SessionEventKind, SessionMode, SessionStart, SessionStartOutcome, SessionStartResult,
    SessionState, UnavailableCapability, UnavailableCapabilityReason, UnknownOutcomeReason,
};
use totum_contract::version::{
    ADAPTER_SUPPORTED_RANGE, ADAPTER_SURFACE_VERSION, ADMIN_SURFACE_VERSION, ProtocolRange, Version,
};

const PRODUCT: &str = "reference";
const SURFACE: &str = "synthetic";
const ADAPTER_VERSION: &str = "0.1.0";
const DECLARED_CAPABILITIES: &[&str] = &[
    "discoverSessions",
    "readStatus",
    "receiveApproval",
    "decideApproval",
    "reply",
    "stop",
];
/// Impronta sintetica dell'azione richiesta dal runtime nelle modalità con
/// richieste: è sempre la stessa e il contratto la tratta come opaca.
const REQUEST_DIGEST: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// Capability dichiarate nell'handshake delle modalità `late-prepared` di
/// M5.1: la sessione dichiarata può ricevere e decidere approvazioni, ma non
/// rispondere a input né fermarsi.
const LATE_DECLARED_CAPABILITIES: &[&str] = &[
    "discoverSessions",
    "readStatus",
    "receiveApproval",
    "decideApproval",
];

/// La sola sessione delle modalità `late-prepared` di M5.1.
const LATE_SESSION: &str = "sess.late";

/// Capability dichiarate dalla sessione nata da un avvio (N3, AD-059): non
/// dichiara `startTask`, che è del runtime, e riceve e decide come una
/// sessione preparata da Totum.
const STARTED_CAPABILITIES: &[&str] = &[
    "readStatus",
    "receiveApproval",
    "decideApproval",
    "receiveInput",
    "reply",
    "stop",
];

/// Ciò che la sessione nata da un avvio non sa fare, col motivo di AD-027.
const STARTED_UNAVAILABLE: &[&str] = &[
    "readTimeline",
    "readFiles",
    "readDiff",
    "pause",
    "resume",
    "retry",
];

/// Avvisi che `hint-before-pong` manda prima di ogni pong: più avvisi
/// ravvicinati devono fondersi, nell'hub, in una sola discovery.
const HINTS_BEFORE_PONG: usize = 3;

/// Prefisso del nome dell'eseguibile da cui si deduce la modalità (M3.3).
const PROGRAM_PREFIX: &str = "totum-reference-adapter";

/// Tutte le modalità dell'adapter, nell'ordine in cui sono descritte sopra.
///
/// È l'elenco da cui il nome dell'eseguibile può dedurre una modalità: quelle
/// che non hanno un comportamento fisso in [`run`] parlano con l'hub dal primo
/// messaggio, come `normal`.
const MODES: &[&str] = &[
    "normal",
    "crash-after-ack",
    "ignore-shutdown",
    "unknown-event",
    "event-before-attach",
    "stale-revision",
    "unrepresented-event",
    "unknown-operation-result",
    "crash-after-hello",
    "silent",
    "stderr-flood",
    "requests",
    "local-decision",
    "stray-request",
    "no-attach-event",
    "failed-delivery",
    "stray-event-on-operation",
    "exit-once",
    "incompatible-major",
    "foreign-product",
    "declared",
    "crash-before-hello",
    "admin-message",
    "garbage",
    "oversized",
    "truncated",
    "late-prepared",
    "late-prepared-silent",
    "hint-before-pong",
    "hint-on-operation",
    "late-effect",
    "start",
];

/// Modalità deducibile dal nome dell'eseguibile.
#[derive(Debug, Eq, PartialEq)]
enum Named {
    /// Nessun suffisso: la modalità predefinita.
    Default,
    /// Il suffisso è una modalità dell'adapter.
    Mode(&'static str),
    /// Il suffisso non è una modalità dell'adapter.
    Unknown(String),
}

/// Legge la modalità dal nome di file dell'eseguibile: `<prefisso>-<modalità>`,
/// con o senza estensione `.exe`. Senza suffisso è la predefinita.
fn named_mode(file_name: &str) -> Named {
    let stem = file_name.strip_suffix(".exe").unwrap_or(file_name);
    let Some(suffix) = stem
        .strip_prefix(PROGRAM_PREFIX)
        .and_then(|rest| rest.strip_prefix('-'))
    else {
        return Named::Default;
    };
    match MODES.iter().find(|mode| **mode == suffix) {
        Some(mode) => Named::Mode(mode),
        None => Named::Unknown(suffix.to_owned()),
    }
}

/// Modalità dichiarata dal nome dell'eseguibile in esecuzione. Un nome non
/// leggibile lascia la modalità predefinita: non è un errore di chi lo avvia.
fn executable_mode() -> Named {
    let Ok(path) = std::env::current_exe() else {
        return Named::Default;
    };
    match path.file_name().and_then(|name| name.to_str()) {
        Some(name) => named_mode(name),
        None => Named::Default,
    }
}

type Failure = Box<dyn Error>;

/// Attesa fra la risposta al primo ping e l'uscita in `exit-once`: lascia
/// all'host il tempo di completare avvio e collegamenti prima della perdita.
const EXIT_ONCE_DELAY: Duration = Duration::from_millis(300);

fn main() {
    let mut args = std::env::args().skip(1);
    // Un argomento esplicito prevale sul nome dell'eseguibile.
    let mode = args.next().unwrap_or_else(|| match executable_mode() {
        Named::Default => "normal".to_owned(),
        Named::Mode(mode) => mode.to_owned(),
        Named::Unknown(suffix) => {
            eprintln!("reference adapter: unknown mode `{suffix}` in the executable name");
            process::exit(2);
        }
    });
    let marker = if mode == "exit-once" {
        args.next()
    } else {
        None
    };
    let start_log = if mode == "start" { args.next() } else { None };
    let declared = if mode == "declared" {
        match (args.next(), args.next()) {
            (Some(product), Some(surface)) => Some((product, surface)),
            _ => {
                eprintln!("reference adapter: declared richiede prodotto e superficie");
                process::exit(2);
            }
        }
    } else {
        None
    };
    let declared = declared
        .as_ref()
        .map(|(product, surface)| (product.as_str(), surface.as_str()));
    match run(&mode, marker.as_deref(), declared, start_log.as_deref()) {
        Ok(()) => {}
        Err(error) => {
            eprintln!("reference adapter: {error}");
            process::exit(3);
        }
    }
}

fn run(
    mode: &str,
    marker: Option<&str>,
    declared: Option<(&str, &str)>,
    start_log: Option<&str>,
) -> Result<(), Failure> {
    match mode {
        "exit-once" => {
            let marker = marker.ok_or("exit-once richiede il percorso del marcatore")?;
            serve("normal", create_marker(marker)?, declared, None)
        }
        "incompatible-major" | "foreign-product" => hello_then_wait(mode, declared),
        "declared" => serve("normal", false, declared, None),
        "crash-before-hello" => process::exit(9),
        "admin-message" => admin_message(),
        "garbage" | "oversized" | "truncated" => emit_hostile_frame(mode),
        // Ogni altra modalità nota parla con l'hub dal primo messaggio, con
        // le varianti di guasto delle prove.
        other if MODES.contains(&other) => serve(other, false, declared, start_log),
        other => {
            eprintln!("reference adapter: unknown mode `{other}`");
            process::exit(2);
        }
    }
}

/// Crea il marcatore di `exit-once` se manca. Vero se lo ha creato: in quel
/// caso l'esecuzione deve terminare dopo il primo ping. Un marcatore già
/// esistente non viene toccato e l'esecuzione si comporta come `normal`.
fn create_marker(marker: &str) -> Result<bool, Failure> {
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(marker)
    {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error.into()),
    }
}

struct Peer {
    reader: StdinLock<'static>,
    writer: StdoutLock<'static>,
    next_id: u64,
}

impl Peer {
    fn connect() -> Self {
        Self {
            reader: io::stdin().lock(),
            writer: io::stdout().lock(),
            next_id: 0,
        }
    }

    fn send(&mut self, body: AdapterMessage) -> Result<(), Failure> {
        self.next_id += 1;
        let id = MessageId::new(format!("ref-{}", self.next_id))?;
        let message = Message {
            envelope: Envelope::new(
                ApiSurface::Adapter,
                ADAPTER_SURFACE_VERSION,
                id,
                body.message_type(),
            ),
            body: Body::Adapter(body),
        };
        let document = totum_contract::encode(&message)?;
        write_frame(&mut self.writer, document.as_bytes())?;
        Ok(())
    }

    fn send_event_with_unrepresented_content(
        &mut self,
        event: SessionEvent,
    ) -> Result<(), Failure> {
        self.next_id += 1;
        let id = MessageId::new(format!("ref-{}", self.next_id))?;
        let body = AdapterMessage::SessionEvent(event);
        let message = Message {
            envelope: Envelope::new(
                ApiSurface::Adapter,
                ADAPTER_SURFACE_VERSION,
                id,
                body.message_type(),
            ),
            body: Body::Adapter(body),
        };
        let mut document = totum_contract::encode(&message)?;
        let trimmed = document
            .strip_suffix('}')
            .ok_or("encoded document is not an object")?;
        document = format!(
            "{trimmed},\"approvalRequest\":{{\"requestId\":\"req.synthetic\",\"decision\":\"approve\"}},\"provenance\":{{\"source\":\"reference\"}}}}"
        );
        write_frame(&mut self.writer, document.as_bytes())?;
        Ok(())
    }

    /// Legge il prossimo messaggio dell'hub, con il suo envelope: serve alle
    /// modalità che registrano ciò che ricevono.
    fn receive(&mut self) -> Result<Message, Failure> {
        let document = read_frame(&mut self.reader)?;
        let message = totum_contract::decode(&document)?;
        match message.body {
            Body::Adapter(_) => Ok(message),
            Body::Admin(_) => Err("admin-surface message on the adapter channel".into()),
            Body::Controller(_) => Err("controller-surface message on the adapter channel".into()),
        }
    }
}

fn hello(mode: &str, declared: Option<(&str, &str)>) -> AdapterHello {
    let foreign = mode == "foreign-product";
    let incompatible = mode == "incompatible-major";
    let (product, surface) = match declared {
        Some((product, surface)) => (product, surface),
        None if foreign => ("other-product", "other-surface"),
        None => (PRODUCT, SURFACE),
    };
    AdapterHello {
        adapter_instance_id: ident::<AdapterInstanceId>("ref.adapter"),
        product_id: ident::<ProductId>(product),
        technical_surface_id: ident::<TechnicalSurfaceId>(surface),
        adapter_version: ADAPTER_VERSION.to_owned(),
        supported_protocol: if incompatible {
            ProtocolRange::new(Version::new(2, 0), Version::new(2, 9))
        } else {
            ADAPTER_SUPPORTED_RANGE
        },
        declared_capabilities: declared_capabilities(mode),
    }
}

/// Vero nelle modalità di prova di M2.1, M2.2, M2.3, M5.1 e C2 in cui l'adapter
/// segnala le richieste del runtime: `requests`, `local-decision`,
/// `stray-request`, `failed-delivery`, `stray-event-on-operation`,
/// `hint-on-operation` e `late-effect`.
fn raises_requests(mode: &str) -> bool {
    matches!(
        mode,
        "requests"
            | "local-decision"
            | "stray-request"
            | "failed-delivery"
            | "stray-event-on-operation"
            | "hint-on-operation"
            | "late-effect"
    )
}

/// Vero nelle modalità `late-prepared` di M5.1, in cui una sola sessione
/// diventa pronta a ricevere approvazioni soltanto dopo il proprio
/// collegamento; `late-prepared` lo annuncia all'hub con un `discoveryHint`,
/// `late-prepared-silent` no.
fn prepares_late(mode: &str) -> bool {
    matches!(mode, "late-prepared" | "late-prepared-silent")
}

/// Capability dichiarate dall'adapter. Nelle modalità con richieste si aggiunge
/// `receiveInput`; nelle modalità `late-prepared` sono le quattro di
/// [`LATE_DECLARED_CAPABILITIES`]; in `normal` l'elenco non cambia.
/// Vero nella modalità `start` (N3, AD-059): l'hello e i runtime dichiarano
/// `startTask`, la sessione nata chiede un'approvazione al collegamento e il
/// processo risponde a un `sessionStart`.
fn starts(mode: &str) -> bool {
    mode == "start"
}

fn declared_capabilities(mode: &str) -> Vec<CapabilityId> {
    if prepares_late(mode) {
        return LATE_DECLARED_CAPABILITIES
            .iter()
            .map(|capability| ident::<CapabilityId>(capability))
            .collect();
    }
    let mut capabilities: Vec<CapabilityId> = DECLARED_CAPABILITIES
        .iter()
        .map(|capability| ident::<CapabilityId>(capability))
        .collect();
    if raises_requests(mode) {
        capabilities.push(ident::<CapabilityId>("receiveInput"));
    }
    if starts(mode) {
        capabilities.push(ident::<CapabilityId>("receiveInput"));
        capabilities.push(ident::<CapabilityId>("startTask"));
    }
    capabilities
}

fn hello_then_wait(mode: &str, declared: Option<(&str, &str)>) -> Result<(), Failure> {
    let mut peer = Peer::connect();
    peer.send(AdapterMessage::AdapterHello(hello(mode, declared)))?;
    let _ = peer.receive();
    Ok(())
}

fn admin_message() -> Result<(), Failure> {
    let mut peer = Peer::connect();
    let message = Message {
        envelope: Envelope::new(
            ApiSurface::Admin,
            ADMIN_SURFACE_VERSION,
            MessageId::new("ref-admin")?,
            MessageType::GetStatus,
        ),
        body: Body::Admin(AdminMessage::GetStatus(GetStatus::default())),
    };
    let document = totum_contract::encode(&message)?;
    write_frame(&mut peer.writer, document.as_bytes())?;
    let _ = peer.receive();
    Ok(())
}

fn emit_hostile_frame(mode: &str) -> Result<(), Failure> {
    let mut writer = io::stdout().lock();
    match mode {
        "garbage" => writer.write_all(b"reference adapter diagnostic, not a frame\n")?,
        "oversized" => {
            writer.write_all(&(u32::try_from(64 * 1024 + 1)?).to_be_bytes())?;
        }
        "truncated" => {
            writer.write_all(&100u32.to_be_bytes())?;
            writer.write_all(b"short body")?;
        }
        _ => unreachable!("chiamata solo per le modalità ostili"),
    }
    writer.flush()?;
    Ok(())
}

/// `exit_after_first_ping` è la modalità `exit-once` (M2.3): dopo aver
/// risposto al primo ping l'adapter attende e termina con codice zero, così
/// l'hub registra la perdita e riavvia la generazione seguente.
fn serve(
    mode: &str,
    exit_after_first_ping: bool,
    declared: Option<(&str, &str)>,
    start_log: Option<&str>,
) -> Result<(), Failure> {
    if mode == "silent" {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        }
    }
    if mode == "stderr-flood" {
        let mut stderr = io::stderr().lock();
        loop {
            let _ = writeln!(stderr, "reference adapter noise that must stay bounded");
        }
    }

    let mut peer = Peer::connect();
    let hello = hello(mode, declared);
    peer.send(AdapterMessage::AdapterHello(hello.clone()))?;
    if mode == "crash-after-hello" {
        process::exit(9);
    }

    let hub = match peer.receive()? {
        Message {
            body: Body::Adapter(AdapterMessage::HubHello(hub)),
            ..
        } => hub,
        _ => return Err("the first hub message must be hubHello".into()),
    };
    hello.verify_hub_hello(&hub)?;

    let mut attached: BTreeSet<String> = BTreeSet::new();
    // Sessioni a cui il runtime ha già rifiutato una decisione: in
    // `failed-delivery` rifiuta soltanto la prima.
    let mut refused: BTreeSet<String> = BTreeSet::new();
    let mut discoveries = DiscoveryState {
        served: 0,
        prepared: false,
        started: Vec::new(),
        index: 0,
    };
    // In M5.1 la richiesta di `sess.late` si segnala una sola volta per processo.
    let mut late_request_sent = false;
    loop {
        // `ignore-shutdown` rifiuta anche la fine dello standard input (D15):
        // l'host chiude il canale subito dopo il messaggio di arresto, e un
        // adapter che rifiuta l'arresto deve restare vivo finché l'host non lo
        // termina, come prova C10 di D6.
        let message = match peer.receive() {
            Ok(message) => message,
            Err(_) if mode == "ignore-shutdown" => {
                std::thread::sleep(Duration::from_secs(3600));
                continue;
            }
            Err(error) => return Err(error),
        };
        // Un avvio di sessione (N3): il registro della prova riceve il
        // documento com'è arrivato, poi la risposta dipende dalla cartella.
        if let Body::Adapter(AdapterMessage::SessionStart(ref start)) = message.body {
            let start = start.clone();
            handle_session_start(&mut peer, &message, start, start_log, &mut discoveries)?;
            continue;
        }
        let body = match message.body {
            Body::Adapter(body) => body,
            other => return Err(format!("unexpected hub message: {other:?}").into()),
        };
        match body {
            AdapterMessage::Discover(discover) => {
                discoveries.served += 1;
                peer.send(AdapterMessage::DiscoveryResult(discovery(
                    mode,
                    &discover,
                    &discoveries,
                )))?;
                if mode == "event-before-attach" {
                    peer.send(AdapterMessage::SessionEvent(SessionEvent {
                        session_id: ident::<SessionId>("sess.one"),
                        revision: 1,
                        event: SessionEventKind::Updated {
                            state: SessionState::Working,
                            mode: None,
                        },
                    }))?;
                }
                // M5.1: la richiesta segue il primo risultato che dichiara le
                // due capability di `sess.late`. L'hub applica quel risultato
                // al catalogo prima di leggere i messaggi che lo seguono.
                if prepares_late(mode) && discoveries.prepared && !late_request_sent {
                    late_request_sent = true;
                    raise_late_request(&mut peer)?;
                }
            }
            AdapterMessage::Attach(attach) => {
                attached.insert(attach.session_id.as_str().to_owned());
                if mode == "unrepresented-event" {
                    peer.send_event_with_unrepresented_content(SessionEvent {
                        session_id: attach.session_id.clone(),
                        revision: 1,
                        event: SessionEventKind::Updated {
                            state: SessionState::Approval,
                            mode: None,
                        },
                    })?;
                } else if starts(mode)
                    && discoveries
                        .started
                        .iter()
                        .any(|session| session.session_id == attach.session_id)
                {
                    // N3: la sessione nata da un avvio, al collegamento, passa
                    // in `approval` e poco dopo chiede un'approvazione, che
                    // il controller decide come per ogni altra sessione.
                    peer.send(AdapterMessage::SessionEvent(SessionEvent {
                        session_id: attach.session_id.clone(),
                        revision: 1,
                        event: SessionEventKind::Updated {
                            state: SessionState::Approval,
                            mode: None,
                        },
                    }))?;
                    let request_id = attach
                        .session_id
                        .as_str()
                        .strip_prefix("sess.")
                        .unwrap_or("started");
                    peer.send(AdapterMessage::RequestRaised(RequestRaised {
                        session_id: attach.session_id.clone(),
                        session_revision: 1,
                        request_id: ident::<RequestId>(&format!("req.{request_id}")),
                        kind: RequestKind::Approval,
                        action: StructuredAction {
                            description: "Run the synthetic started test command".to_owned(),
                            digest: ident::<ActionDigest>(REQUEST_DIGEST),
                        },
                        explanation: None,
                        expires_at_unix_ms: None,
                        reported_risk: None,
                    }))?;
                } else {
                    for event in events_after_attach(mode, &attach) {
                        peer.send(AdapterMessage::SessionEvent(event))?;
                    }
                    if raises_requests(mode) {
                        raise_requests(&mut peer, mode, &attach)?;
                    }
                    // M5.1: dal collegamento di `sess.late` la sessione è
                    // pronta. L'evento l'ha appena portata in `approval`;
                    // l'avviso che segue chiede all'hub la discovery che lo
                    // dichiarerà, così la richiesta potrà essere verificata.
                    if prepares_late(mode) && attach.session_id.as_str() == LATE_SESSION {
                        discoveries.prepared = true;
                        if mode == "late-prepared" {
                            peer.send(AdapterMessage::DiscoveryHint(discovery_hint(&[
                                LATE_SESSION,
                            ])))?;
                        }
                    }
                }
            }
            AdapterMessage::Detach(detach) => {
                attached.remove(detach.session_id.as_str());
            }
            AdapterMessage::Operation(operation) => {
                handle_operation(&mut peer, mode, &attached, &mut refused, operation)?;
            }
            AdapterMessage::Ping(ping) => {
                // In `hint-before-pong` ogni risposta dell'hub — e quindi ogni
                // discovery, che l'hub chiude con un ping — provoca nuovi
                // avvisi: scritti prima del pong, l'host li legge di certo
                // mentre attende la risposta.
                if mode == "hint-before-pong" {
                    for _ in 0..HINTS_BEFORE_PONG {
                        peer.send(AdapterMessage::DiscoveryHint(discovery_hint(&["sess.one"])))?;
                    }
                }
                peer.send(AdapterMessage::Pong(Pong { nonce: ping.nonce }))?;
                if exit_after_first_ping {
                    std::thread::sleep(EXIT_ONCE_DELAY);
                    process::exit(0);
                }
            }
            AdapterMessage::Shutdown(_) if mode != "ignore-shutdown" => return Ok(()),
            AdapterMessage::Shutdown(_) => {}
            other => {
                return Err(format!("unexpected hub message: {other:?}").into());
            }
        }
    }
}

/// Ciò che le modalità di prova tengono fra una discovery e l'altra.
struct DiscoveryState {
    /// Discovery servite in questa generazione, compresa la prima.
    served: u64,
    /// Nelle modalità `late-prepared` di M5.1: `sess.late` è stata collegata
    /// e da ora ogni discovery la dichiara pronta a ricevere approvazioni.
    prepared: bool,
    /// Le sessioni nate da un avvio (N3, AD-059): ogni discovery successiva
    /// le ridichiara finché vivono, così restano nel catalogo.
    started: Vec<SessionDescriptor>,
    /// Numero dell'ultima sessione nata da un avvio.
    index: u64,
}

fn discovery(mode: &str, request: &Discover, state: &DiscoveryState) -> DiscoveryResult {
    if prepares_late(mode) {
        return late_discovery(request, state.prepared);
    }
    let mut result = DiscoveryResult {
        discovery_id: request.discovery_id.clone(),
        runtimes: vec![
            RuntimeInstance {
                runtime_id: ident::<RuntimeInstanceId>("rt.alpha"),
                product_id: ident::<ProductId>(PRODUCT),
                technical_surface_id: ident::<TechnicalSurfaceId>(SURFACE),
                runtime_version: ADAPTER_VERSION.to_owned(),
                state: RuntimeState::Available,
                declared_capabilities: approval_runtime_capabilities(mode),
            },
            RuntimeInstance {
                runtime_id: ident::<RuntimeInstanceId>("rt.beta"),
                product_id: ident::<ProductId>(PRODUCT),
                technical_surface_id: ident::<TechnicalSurfaceId>(SURFACE),
                runtime_version: ADAPTER_VERSION.to_owned(),
                state: RuntimeState::Available,
                declared_capabilities: input_runtime_capabilities(mode),
            },
        ],
        projects: vec![
            ProjectDescriptor {
                project_id: ident::<ProjectId>("proj.one"),
                // In `hint-before-pong` ogni discovery successiva alla prima
                // annuncia, con i suoi avvisi, un cambiamento reale: l'etichetta
                // porta il numero della discovery, così ogni snapshot cambia il
                // catalogo, si journala e le discovery si contano nel journal.
                label: Some(if mode == "hint-before-pong" && state.served > 1 {
                    format!("Synthetic One {}", state.served)
                } else {
                    "Synthetic One".to_owned()
                }),
            },
            ProjectDescriptor {
                project_id: ident::<ProjectId>("proj.two"),
                label: Some("Synthetic Two".to_owned()),
            },
        ],
        sessions: vec![
            SessionDescriptor {
                session_id: ident::<SessionId>("sess.one"),
                project_id: ident::<ProjectId>("proj.one"),
                runtime_id: ident::<RuntimeInstanceId>("rt.alpha"),
                mode: SessionMode::Observed,
                state: SessionState::Working,
                conversation: ConversationRef {
                    conversation_id: ident::<ConversationId>("conv.shared"),
                },
                execution: ExecutionRef {
                    execution_id: ident::<ExecutionId>("exec.one"),
                },
                declared_capabilities: approval_session_capabilities(mode),
                unavailable_capabilities: Vec::new(),
            },
            SessionDescriptor {
                session_id: ident::<SessionId>("sess.two"),
                project_id: ident::<ProjectId>("proj.two"),
                runtime_id: ident::<RuntimeInstanceId>("rt.beta"),
                mode: SessionMode::Observed,
                state: SessionState::Input,
                conversation: ConversationRef {
                    conversation_id: ident::<ConversationId>("conv.shared"),
                },
                execution: ExecutionRef {
                    execution_id: ident::<ExecutionId>("exec.two"),
                },
                declared_capabilities: input_session_capabilities(mode),
                unavailable_capabilities: Vec::new(),
            },
            SessionDescriptor {
                session_id: ident::<SessionId>("sess.three"),
                project_id: ident::<ProjectId>("proj.two"),
                runtime_id: ident::<RuntimeInstanceId>("rt.beta"),
                mode: SessionMode::Observed,
                state: SessionState::Paused,
                conversation: ConversationRef {
                    conversation_id: ident::<ConversationId>("conv.other"),
                },
                execution: ExecutionRef {
                    execution_id: ident::<ExecutionId>("exec.three"),
                },
                declared_capabilities: vec![ident::<CapabilityId>("readStatus")],
                unavailable_capabilities: Vec::new(),
            },
        ],
    };
    // N3: le sessioni nate da un avvio sono dichiarate finché vivono, così una
    // discovery successiva non le lascia `offline`; con loro i progetti
    // dell'operazione, che il contratto pretende nell'elenco, senza etichetta
    // perché quella del telefono viene dall'elenco locale e non dal catalogo.
    for session in &state.started {
        if !result
            .projects
            .iter()
            .any(|project| project.project_id == session.project_id)
        {
            result.projects.push(ProjectDescriptor {
                project_id: session.project_id.clone(),
                label: None,
            });
        }
        result.sessions.push(session.clone());
    }
    result
}

/// La discovery delle modalità `late-prepared` di M5.1: una sola sessione,
/// `sess.late`, osservata e non conclusa, sul runtime `rt.late` e nel progetto
/// `proj.late`. Prima del collegamento l'adapter non può ricevere né decidere
/// approvazioni per lei e lo dichiara in `unavailableCapabilities`; dal
/// collegamento la dichiara in `approval`, con le due capability fra quelle
/// dichiarate e senza voci in `unavailableCapabilities`.
fn late_discovery(request: &Discover, prepared: bool) -> DiscoveryResult {
    let (state, declared, unavailable): (
        SessionState,
        Vec<CapabilityId>,
        Vec<UnavailableCapability>,
    ) = if prepared {
        (
            SessionState::Approval,
            ["readStatus", "receiveApproval", "decideApproval"]
                .iter()
                .map(|name| ident::<CapabilityId>(name))
                .collect(),
            Vec::new(),
        )
    } else {
        (
            SessionState::Working,
            vec![ident::<CapabilityId>("readStatus")],
            ["receiveApproval", "decideApproval"]
                .iter()
                .map(|name| UnavailableCapability {
                    capability: ident::<CapabilityId>(name),
                    reason: UnavailableCapabilityReason::SessionNotPrepared,
                })
                .collect(),
        )
    };
    DiscoveryResult {
        discovery_id: request.discovery_id.clone(),
        runtimes: vec![RuntimeInstance {
            runtime_id: ident::<RuntimeInstanceId>("rt.late"),
            product_id: ident::<ProductId>(PRODUCT),
            technical_surface_id: ident::<TechnicalSurfaceId>(SURFACE),
            runtime_version: ADAPTER_VERSION.to_owned(),
            state: RuntimeState::Available,
            declared_capabilities: LATE_DECLARED_CAPABILITIES
                .iter()
                .map(|name| ident::<CapabilityId>(name))
                .collect(),
        }],
        projects: vec![ProjectDescriptor {
            project_id: ident::<ProjectId>("proj.late"),
            label: Some("Synthetic Late".to_owned()),
        }],
        sessions: vec![SessionDescriptor {
            session_id: ident::<SessionId>(LATE_SESSION),
            project_id: ident::<ProjectId>("proj.late"),
            runtime_id: ident::<RuntimeInstanceId>("rt.late"),
            mode: SessionMode::Observed,
            state,
            conversation: ConversationRef {
                conversation_id: ident::<ConversationId>("conv.late"),
            },
            execution: ExecutionRef {
                execution_id: ident::<ExecutionId>("exec.late"),
            },
            declared_capabilities: declared,
            unavailable_capabilities: unavailable,
        }],
    }
}

/// Il descrittore della sessione nata da un avvio (N3, AD-059): l'esecuzione
/// `index` sul runtime `rt.alpha`, nel progetto indicato, in modalità
/// `managed` e al lavoro dalla revisione zero.
fn started_descriptor(index: u64, project_id: ProjectId) -> SessionDescriptor {
    SessionDescriptor {
        session_id: ident::<SessionId>(&format!("sess.started.{index}")),
        project_id,
        runtime_id: ident::<RuntimeInstanceId>("rt.alpha"),
        mode: SessionMode::Managed,
        state: SessionState::Working,
        conversation: ConversationRef {
            conversation_id: ident::<ConversationId>(&format!("conv.started.{index}")),
        },
        execution: ExecutionRef {
            execution_id: ident::<ExecutionId>(&format!("exec.started.{index}")),
        },
        declared_capabilities: STARTED_CAPABILITIES
            .iter()
            .map(|capability| ident::<CapabilityId>(capability))
            .collect(),
        unavailable_capabilities: STARTED_UNAVAILABLE
            .iter()
            .map(|capability| UnavailableCapability {
                capability: ident::<CapabilityId>(capability),
                reason: UnavailableCapabilityReason::NotImplemented,
            })
            .collect(),
    }
}

/// Servisce un avvio di sessione (N3, AD-059). Con un registro, l'adapter vi
/// scrive il `sessionStart` ricevuto, un documento per riga. Entro i due
/// secondi risponde `operationAccepted` oppure `operationRejected`; l'esito
/// segue subito dopo, salvo `proj.slow`. Il comportamento dipende
/// dall'ultima cartella di `cwd`: vedi il modulo.
fn handle_session_start(
    peer: &mut Peer,
    message: &Message,
    start: SessionStart,
    start_log: Option<&str>,
    state: &mut DiscoveryState,
) -> Result<(), Failure> {
    if let Some(path) = start_log {
        let document = totum_contract::encode(message)?;
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        writeln!(file, "{document}")?;
    }
    let folder = Path::new(&start.cwd)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let SessionStart {
        operation_id,
        project_id,
        ..
    } = start;
    if folder == "proj.refuse" {
        // Come un adapter che trova `cwd` fuori dalla propria radice
        // osservata: nulla è stato creato, e il dettaglio non nomina il
        // percorso.
        return peer.send(AdapterMessage::OperationRejected(OperationRejected {
            operation_id,
            error: ProtocolError::invalid_payload("cwd is outside the observed root"),
        }));
    }
    peer.send(AdapterMessage::OperationAccepted(OperationAccepted {
        operation_id: operation_id.clone(),
    }))?;
    if folder == "proj.crash" {
        process::exit(9);
    }
    // L'esito segue subito dopo l'accettazione, con la sessione quando ne
    // nasce una. `proj.stray` conclude `started` nominando un altro progetto;
    // ogni altra cartella riesce col progetto dell'operazione.
    let (outcome, session) = match folder {
        "proj.slow" => return Ok(()),
        "proj.fail" => (
            SessionStartOutcome::Failed {
                error: ProtocolError::new(ErrorCode::AdapterFailure, false),
            },
            None,
        ),
        "proj.uncertain" => (
            SessionStartOutcome::OutcomeUnknown {
                reason: UnknownOutcomeReason::RuntimeUnobservable,
            },
            None,
        ),
        _ => {
            let project = if folder == "proj.stray" {
                ident::<ProjectId>("proj.other")
            } else {
                project_id
            };
            state.index += 1;
            let descriptor = started_descriptor(state.index, project);
            state.started.push(descriptor.clone());
            (SessionStartOutcome::Started, Some(Box::new(descriptor)))
        }
    };
    peer.send(AdapterMessage::SessionStartResult(SessionStartResult {
        operation_id,
        outcome,
        session,
    }))
}

/// Un avviso di discovery per le sessioni indicate.
fn discovery_hint(session_ids: &[&str]) -> DiscoveryHint {
    DiscoveryHint {
        session_ids: session_ids
            .iter()
            .map(|id| ident::<SessionId>(id))
            .collect(),
    }
}

/// Segnala la richiesta di approvazione di `sess.late` (M5.1), subito dopo il
/// risultato di discovery che ha dichiarato le due capability della sessione:
/// così l'hub la verifica senza sospendere l'adapter. La revisione è quella
/// dell'evento del collegamento, che ha portato la sessione in `approval`.
fn raise_late_request(peer: &mut Peer) -> Result<(), Failure> {
    peer.send(AdapterMessage::RequestRaised(RequestRaised {
        session_id: ident::<SessionId>(LATE_SESSION),
        session_revision: 1,
        request_id: ident::<RequestId>("req.late.one"),
        kind: RequestKind::Approval,
        action: StructuredAction {
            description: "Run the synthetic late test command".to_owned(),
            digest: ident::<ActionDigest>(REQUEST_DIGEST),
        },
        explanation: None,
        expires_at_unix_ms: None,
        reported_risk: Some(RiskClass::Low),
    }))
}

/// Capability di `rt.beta`, il runtime di `sess.two` e `sess.three`. Nelle
/// modalità con richieste dichiara anche `receiveInput`: le capability
/// effettive di una sessione sono l'intersezione dei tre livelli dichiarati
/// (D7), quindi senza questa la `receiveInput` di `sess.two` non sarebbe
/// effettiva e l'hub di M2.2 rifiuterebbe la provenienza della richiesta di
/// input. In `normal` l'elenco non cambia.
fn input_runtime_capabilities(mode: &str) -> Vec<CapabilityId> {
    let names: &[&str] = if raises_requests(mode) {
        &["discoverSessions", "readStatus", "reply", "receiveInput"]
    } else {
        &["discoverSessions", "readStatus", "reply"]
    };
    let mut capabilities: Vec<CapabilityId> = names
        .iter()
        .map(|name| ident::<CapabilityId>(name))
        .collect();
    if starts(mode) {
        capabilities.push(ident::<CapabilityId>("startTask"));
    }
    capabilities
}

/// Capability di `rt.alpha`, il runtime che in `start` crea le sessioni: in
/// quella modalità riceve e decide approvazioni, risponde a input, si ferma
/// e avvia sessioni; nelle altre è quella di `normal`.
fn approval_runtime_capabilities(mode: &str) -> Vec<CapabilityId> {
    let names: &[&str] = if starts(mode) {
        &[
            "discoverSessions",
            "readStatus",
            "receiveApproval",
            "decideApproval",
            "receiveInput",
            "reply",
            "stop",
            "startTask",
        ]
    } else {
        &[
            "discoverSessions",
            "readStatus",
            "receiveApproval",
            "decideApproval",
            "stop",
        ]
    };
    names
        .iter()
        .map(|name| ident::<CapabilityId>(name))
        .collect()
}

/// Capability di `sess.two`. Nelle modalità con richieste la sessione riceve
/// anche le richieste di input del runtime; in `normal` non cambia.
fn input_session_capabilities(mode: &str) -> Vec<CapabilityId> {
    let names: &[&str] = if raises_requests(mode) {
        &["readStatus", "reply", "receiveInput"]
    } else {
        &["readStatus", "reply"]
    };
    names
        .iter()
        .map(|name| ident::<CapabilityId>(name))
        .collect()
}

/// Capability di `sess.one`. Nelle modalità con richieste la sessione dichiara
/// anche `decideApproval`: l'hub di M2.2 consegna una decisione remota come
/// operazione `approve`, che l'host D6 accetta soltanto per una sessione che
/// dichiara quella capability. In `normal` l'elenco non cambia, così la prova
/// D8 della capability mancante continua a valere.
fn approval_session_capabilities(mode: &str) -> Vec<CapabilityId> {
    let names: &[&str] = if raises_requests(mode) {
        &["readStatus", "receiveApproval", "decideApproval", "stop"]
    } else {
        &["readStatus", "receiveApproval", "stop"]
    };
    names
        .iter()
        .map(|name| ident::<CapabilityId>(name))
        .collect()
}

fn events_after_attach(mode: &str, attach: &Attach) -> Vec<SessionEvent> {
    let updated = |state: SessionState, revision: u64| SessionEvent {
        session_id: attach.session_id.clone(),
        revision,
        event: SessionEventKind::Updated { state, mode: None },
    };
    match mode {
        "unknown-event" => vec![SessionEvent {
            session_id: ident::<SessionId>("sess.unknown"),
            revision: 1,
            event: SessionEventKind::Ended {
                completion: CompletionReason::Unknown,
            },
        }],
        "stale-revision" => vec![
            updated(SessionState::Input, 2),
            updated(SessionState::Input, 1),
        ],
        // Il collegamento non produce alcun evento (prove dell'hub di M2.2):
        // le sessioni restano allo stato e alla revisione zero della discovery.
        "no-attach-event" => Vec::new(),
        // M5.1: il collegamento di `sess.late` la porta in `approval`, alla
        // revisione 1, che sarà quella della richiesta.
        _ if prepares_late(mode) && attach.session_id.as_str() == LATE_SESSION => {
            vec![updated(SessionState::Approval, 1)]
        }
        // La richiesta di approvazione di `sess.one` segue un evento che porta
        // la sessione in `approval`, con la stessa revisione della richiesta.
        _ if raises_requests(mode) && attach.session_id.as_str() == "sess.one" => {
            vec![updated(SessionState::Approval, 1)]
        }
        _ => vec![updated(SessionState::Input, 1)],
    }
}

/// Segnala la richiesta del runtime dopo l'evento di sessione (M2.1):
/// `sess.one` chiede un'approvazione, con classe riportata `low`, e `sess.two`
/// un input, senza classe riportata; entrambe con la revisione 1 dell'evento
/// appena inviato. Le altre sessioni non chiedono nulla. In `local-decision`
/// l'approvazione di `sess.one` è chiusa subito nel terminale, prima che una
/// decisione remota possa arrivare. In `stray-request` (M2.2) la richiesta che
/// `sess.one` avrebbe aperto riguarda invece `sess.ghost`, che la discovery
/// non dichiara: serve alla prova della provenienza violata.
fn raise_requests(peer: &mut Peer, mode: &str, attach: &Attach) -> Result<(), Failure> {
    let stray = mode == "stray-request" && attach.session_id.as_str() == "sess.one";
    let (session_id, request_id, kind, description, reported_risk) = if stray {
        (
            ident::<SessionId>("sess.ghost"),
            "req.approval.ghost",
            RequestKind::Approval,
            "Run the synthetic test command",
            Some(RiskClass::Low),
        )
    } else {
        match attach.session_id.as_str() {
            "sess.one" => (
                attach.session_id.clone(),
                "req.approval.one",
                RequestKind::Approval,
                "Run the synthetic test command",
                Some(RiskClass::Low),
            ),
            "sess.two" => (
                attach.session_id.clone(),
                "req.input.two",
                RequestKind::Input,
                "Answer the synthetic runtime question",
                None,
            ),
            _ => return Ok(()),
        }
    };
    let request_id = ident::<RequestId>(request_id);
    peer.send(AdapterMessage::RequestRaised(RequestRaised {
        session_id,
        session_revision: 1,
        request_id: request_id.clone(),
        kind,
        action: StructuredAction {
            description: description.to_owned(),
            digest: ident::<ActionDigest>(REQUEST_DIGEST),
        },
        explanation: None,
        expires_at_unix_ms: None,
        reported_risk,
    }))?;
    if mode == "local-decision" && attach.session_id.as_str() == "sess.one" {
        peer.send(AdapterMessage::RequestResolved(RequestResolved {
            session_id: attach.session_id.clone(),
            request_id,
            resolution: RequestResolution::Applied,
        }))?;
    }
    Ok(())
}

fn handle_operation(
    peer: &mut Peer,
    mode: &str,
    attached: &BTreeSet<String>,
    refused: &mut BTreeSet<String>,
    operation: Operation,
) -> Result<(), Failure> {
    // In `stray-event-on-operation` (prove dell'hub di M2.3) il runtime, prima
    // di rispondere all'operazione, invia un evento per una sessione che la
    // discovery non dichiara: l'host D6 lo rifiuta e mette fine alla
    // generazione durante la consegna.
    if mode == "stray-event-on-operation" {
        peer.send(AdapterMessage::SessionEvent(SessionEvent {
            session_id: ident::<SessionId>("sess.ghost"),
            revision: 1,
            event: SessionEventKind::Updated {
                state: SessionState::Working,
                mode: None,
            },
        }))?;
    }
    // In `hint-on-operation` (prove dell'hub di M5.1) il runtime, prima di
    // rispondere all'operazione, avvisa che qualcosa è cambiato in una sessione
    // che la discovery non dichiara: l'host conserva l'avviso, l'operazione
    // procede e l'hub non verifica l'identificativo né sospende l'adapter.
    if mode == "hint-on-operation" {
        peer.send(AdapterMessage::DiscoveryHint(discovery_hint(&[
            "sess.ghost",
        ])))?;
    }
    if !attached.contains(operation.session_id.as_str()) {
        return peer.send(AdapterMessage::OperationRejected(OperationRejected {
            operation_id: operation.operation_id.clone(),
            error: ProtocolError::new(ErrorCode::TargetUnavailable, false),
        }));
    }
    // In `failed-delivery` (prove dell'hub di M2.2) il runtime rifiuta la
    // prima decisione consegnata a una sessione e applica le successive: la
    // consegna fallisce e l'hub riapre la richiesta con una revisione nuova.
    if mode == "failed-delivery" && refused.insert(operation.session_id.as_str().to_owned()) {
        return peer.send(AdapterMessage::OperationRejected(OperationRejected {
            operation_id: operation.operation_id.clone(),
            error: ProtocolError::new(ErrorCode::AdapterFailure, true),
        }));
    }
    if let Some(capability) = capability_for(&operation.operation)
        && !DECLARED_CAPABILITIES.contains(&capability)
    {
        return peer.send(AdapterMessage::OperationRejected(OperationRejected {
            operation_id: operation.operation_id.clone(),
            error: ProtocolError::new(ErrorCode::UnsupportedCapability, false),
        }));
    }

    peer.send(AdapterMessage::OperationAccepted(OperationAccepted {
        operation_id: operation.operation_id.clone(),
    }))?;
    if mode == "crash-after-ack" {
        process::exit(9);
    }

    if mode == "unknown-operation-result" {
        let unknown = OperationId::new("op.unknown")?;
        return peer.send(AdapterMessage::OperationResult(OperationResult {
            operation_id: unknown,
            outcome: OperationOutcome::Succeeded { summary: None },
        }));
    }

    // In `late-effect` (prove di C2) il runtime accetta la decisione ma non
    // lascia osservare l'effetto entro la risposta: l'esito dell'operazione è
    // incerto, e l'effetto si vede soltanto dopo, con `requestResolved`.
    if mode == "late-effect"
        && let Some(request_id) = request_of(&operation.operation)
    {
        peer.send(AdapterMessage::OperationResult(OperationResult {
            operation_id: operation.operation_id.clone(),
            outcome: OperationOutcome::OutcomeUnknown {
                reason: UnknownOutcomeReason::RuntimeUnobservable,
            },
        }))?;
        return peer.send(AdapterMessage::RequestResolved(RequestResolved {
            session_id: operation.session_id.clone(),
            request_id,
            resolution: RequestResolution::Applied,
        }));
    }

    peer.send(AdapterMessage::OperationResult(OperationResult {
        operation_id: operation.operation_id,
        outcome: OperationOutcome::Succeeded {
            summary: Some("synthetic operation".to_owned()),
        },
    }))
}

fn capability_for(operation: &OperationBody) -> Option<&'static str> {
    match operation {
        OperationBody::Approve { .. } | OperationBody::Reject { .. } => Some("decideApproval"),
        OperationBody::Reply { .. } => Some("reply"),
        OperationBody::Stop => Some("stop"),
    }
}

/// Richiesta a cui l'operazione si riferisce, se ne ha una.
fn request_of(operation: &OperationBody) -> Option<RequestId> {
    match operation {
        OperationBody::Approve { request_id, .. }
        | OperationBody::Reject { request_id, .. }
        | OperationBody::Reply { request_id, .. } => Some(request_id.clone()),
        OperationBody::Stop => None,
    }
}

fn ident<T>(value: &str) -> T
where
    T: std::str::FromStr,
    T::Err: std::fmt::Debug,
{
    value.parse().expect("synthetic identifier is valid")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mode_is_declared_once() {
        let mut sorted = MODES.to_vec();
        sorted.sort_unstable();
        let mut unique = sorted.clone();
        unique.dedup();
        assert_eq!(sorted, unique, "nessuna modalità è dichiarata due volte");
        // Le modalità a comportamento fisso in `run` e la predefinita fanno
        // parte dell'elenco: tutto il resto passa da `serve`.
        for fixed in [
            "normal",
            "exit-once",
            "incompatible-major",
            "foreign-product",
            "crash-before-hello",
            "admin-message",
            "garbage",
            "oversized",
            "truncated",
        ] {
            assert!(
                MODES.contains(&fixed),
                "{fixed} è una modalità dell'adapter"
            );
        }
    }

    #[test]
    fn the_mode_is_read_from_the_executable_name_with_or_without_the_extension() {
        assert_eq!(named_mode("totum-reference-adapter"), Named::Default);
        assert_eq!(named_mode("totum-reference-adapter.exe"), Named::Default);
        assert_eq!(
            named_mode("adapter"),
            Named::Default,
            "senza prefisso è la predefinita"
        );
        for mode in MODES {
            assert_eq!(
                named_mode(&format!("totum-reference-adapter-{mode}")),
                Named::Mode(mode),
                "{mode}"
            );
            assert_eq!(
                named_mode(&format!("totum-reference-adapter-{mode}.exe")),
                Named::Mode(mode),
                "{mode}.exe"
            );
        }
    }

    #[test]
    fn an_unknown_suffix_is_an_error_and_not_the_default_mode() {
        assert_eq!(
            named_mode("totum-reference-adapter-bogus"),
            Named::Unknown("bogus".to_owned())
        );
        assert_eq!(
            named_mode("totum-reference-adapter-bogus.exe"),
            Named::Unknown("bogus".to_owned())
        );
        // Il suffisso vuoto non è una modalità.
        assert_eq!(
            named_mode("totum-reference-adapter-"),
            Named::Unknown(String::new())
        );
        assert_eq!(
            named_mode("totum-reference-adapter-.exe"),
            Named::Unknown(String::new())
        );
        // Il suffisso è una modalità intera, non un prefisso.
        assert_eq!(
            named_mode("totum-reference-adapter-request"),
            Named::Unknown("request".to_owned())
        );
    }
}
