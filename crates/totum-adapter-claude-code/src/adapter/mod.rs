//! L'eseguibile `totum-adapter-claude-code`: parla la superficie C su
//! stdin/stdout, come l'adapter di riferimento del repository pubblico.
//!
//! Avvio, nell'ordine: argomenti (un errore viene prima di qualunque cornice),
//! socket degli hook (aperto **prima** dell'hello), sonda della versione,
//! `adapterHello`, attesa di `hubHello` e verifica della sua coerenza. Poi il
//! ciclo: discovery, attach/detach, segnali degli hook, ping, operazioni,
//! arresto su `shutdown` o alla fine di stdin.
//!
//! Da M5 l'adapter prende le decisioni di approvazione. Una `PermissionRequest`
//! dell'hook apre una richiesta (`requestRaised`) e la sua connessione resta
//! aperta finché la richiesta non si chiude: con la decisione dell'hub
//! (`operationAccepted`, consegna all'hook, `operationResult`) oppure
//! localmente (`requestResolved`: l'hook chiude, un segnale successivo della
//! stessa esecuzione, la scadenza; il `detach` chiude senza `requestResolved`,
//! perché l'hub ha già tolto la sessione dai collegati). Il ciclo principale
//! resta sempre reattivo: non attende mai su una connessione, che vive in un
//! thread per conto suo (`hook_socket::Connection`), e le scadenze delle
//! richieste sono le uniche attese con un limite di tempo.
//!
//! L'hub accetta una `requestRaised` soltanto dopo il risultato di discovery
//! che dichiara le capability delle approvazioni per la sessione. Una
//! richiesta aperta prima si **trattiene**: lo stato della sessione cambia
//! subito, ma `requestRaised` parte subito dopo quel risultato, e se prima
//! la richiesta si chiude l'hub non ne sa nulla.
//!
//! Da M5.1 è l'adapter a sollecitare quel risultato: il segnale che rende
//! pronta un'esecuzione che l'ultimo `discoveryResult` ha riportato all'hub
//! senza le capability delle approvazioni è seguito da un `discoveryHint`,
//! una volta per passaggio — finché un risultato non la riporta di nuovo — e
//! soltanto per un'esecuzione che l'hub conosce già. L'avviso non concede
//! nulla: abbrevia l'attesa della discovery, che da sola decide le capability.
//!
//! Da M6.1 la sessione offre anche `receiveInput` e `reply` quando una
//! connessione del canale di Claude Code (`channel_socket`) è aperta per la
//! sua conversazione: un `idle_prompt` degli hook apre una richiesta di input,
//! la `reply` dell'hub porta il testo al processo MCP e l'esito si osserva dai
//! segnali degli hook (`input_requests`). Senza canale le due capability non
//! compaiono e una richiesta di input non si apre.
//!
//! Da M6.2 una sessione **background** avviata da Totum (`kind: background` e
//! nome `totum-`) le offre anche senza canale: il `Stop` del turno apre la
//! richiesta e la `reply` parte con `claude --resume` sotto un PTY di un
//! thread dedicato. La riga «Sent your prompt» prova la consegna; il consumo
//! lo prova lo stesso effetto osservabile di M6.1, e un sender uscito senza
//! quella riga è un rifiuto certo. Un `UserPromptSubmit` con la richiesta
//! ancora aperta è la prima decisione e la chiude.
//!
//! Da M7-C1 una `PermissionRequest` di un'esecuzione che non può ancora
//! ricevere una decisione non chiude subito la connessione dell'hook: cornice
//! e connessione restano trattenute (`held`) fino all'`Attach` della sessione,
//! e comunque non oltre `--held-permission-ms` dall'arrivo. All'`Attach`
//! l'adapter riapplica il segnale `approval` e pubblica la richiesta secondo
//! la regola di M5; se l'hook non attende più, o se la scadenza della
//! decisione è già passata, la richiesta si scarta in silenzio. Un'esecuzione
//! conclusa o scomparsa dalla discovery non trattiene nulla.
//!
//! Codici di uscita: 0 per l'arresto ordinato, 2 per un errore di avvio
//! (argomenti o socket), 3 per un guasto dell'hub o dell'adapter. Un
//! messaggio che non è della superficie C o una cornice non valida termina il
//! processo: il guasto è dell'hub e l'adapter non lo maschera. In ogni caso di
//! arresto le connessioni aperte si chiudono senza decisione.

mod channel;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::env;
use std::io::{self, StdoutLock};
use std::os::unix::net::UnixStream;
use std::process;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use totum_contract::envelope::{ApiSurface, Envelope};
use totum_contract::error::{ErrorCode, ProtocolError};
use totum_contract::frame::write_frame;
use totum_contract::ids::{AdapterInstanceId, MessageId, OperationId, RequestId, SessionId};
use totum_contract::message::{AdapterMessage, Body, Message};
use totum_contract::surface_b::{RequestKind, StructuredAction};
use totum_contract::surface_c::{
    Discover, DiscoveryHint, Operation, OperationAccepted, OperationBody, OperationOutcome,
    OperationRejected, OperationResult, Pong, RequestRaised, RequestResolution, RequestResolved,
    SessionState, UnknownOutcomeReason,
};
use totum_contract::version::ADAPTER_SURFACE_VERSION;

use crate::args;
use crate::channel_socket::{self, ChannelConnection, ChannelEvent, OutcomeStatus};
use crate::child::{self, ChildResult, ChildSpec, Control};
use crate::decision::{Decision, DecisionFrame};
use crate::discovery;
use crate::held::{Held, HeldPermissions};
use crate::hook_socket::{self, Connection, ConnectionEvent};
use crate::input_requests::{self, InputRequests};
use crate::requests::{ClosedReason, Emission, LocalClose, Requests, View};
use crate::resume::{self, Report as ResumeReport};
use crate::root::ObserveRoot;
use crate::sessions::{
    DiscoveryOutcome, SessionTable, SignalOutcome, declares_approvals, declares_input,
};
use crate::signal::{HookFrame, RequestFrame, SignalFrame};
use crate::state::{self, SignalEffect};

use channel::{Event, ResumeEvent};

/// Codice di uscita per un errore di avvio (argomenti o socket degli hook).
pub const EXIT_STARTUP: i32 = 2;

/// Codice di uscita per un guasto dell'hub o dell'adapter.
pub const EXIT_FATAL: i32 = 3;

/// Perché il processo termina con un codice diverso da zero.
///
/// Il messaggio è redatto: nomi di argomenti e tipi di messaggio, mai il
/// contenuto dei segnali o dei messaggi dell'hub.
#[derive(Debug)]
pub struct Exit {
    code: i32,
    message: String,
}

impl Exit {
    /// Codice di uscita del processo.
    pub fn code(&self) -> i32 {
        self.code
    }

    /// Messaggio redatto da scrivere su stderr.
    pub fn message(&self) -> &str {
        &self.message
    }

    fn startup(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_STARTUP,
            message: message.into(),
        }
    }

    fn fatal(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_FATAL,
            message: message.into(),
        }
    }

    fn internal(what: &str) -> Self {
        Self::fatal(format!("invariante interno violato: {what}"))
    }
}

/// Esegue l'adapter fino all'arresto. Al ritorno le connessioni delle richieste
/// sono chiuse e il socket degli hook è già stato rimosso.
pub fn run() -> Result<(), Exit> {
    let config = args::parse(env::args_os()).map_err(|error| Exit::startup(error.0))?;
    let root = ObserveRoot::new(&config.observe_root);
    // Il socket si apre prima dell'hello: quando l'hub riceve l'hello, i
    // segnali degli hook sono già accettati.
    let (socket, listener) = hook_socket::bind(&config.hook_socket).map_err(Exit::startup)?;
    let table = SessionTable::new().map_err(|_| Exit::internal("identificatori costanti"))?;
    let (sender, events) = mpsc::channel();
    // Anche il canale si apre prima dell'hello: quando l'hub riceve l'hello,
    // un evento del canale è già accettato.
    let channel = match &config.channel_socket {
        Some(path) => {
            let (guard, listener) = channel_socket::bind(path).map_err(Exit::startup)?;
            let channel_sender = sender.clone();
            spawn("totum-cc-channels", move || {
                channel_socket::serve(listener, move |event| {
                    channel_sender.send(Event::Channel(event)).is_ok()
                })
            })?;
            Some(guard)
        }
        None => None,
    };
    let hook_sender = sender.clone();
    spawn("totum-cc-hooks", move || {
        hook_socket::serve(listener, move |frame| {
            hook_sender.send(Event::Hook(frame)).is_ok()
        })
    })?;
    spawn("totum-cc-stdin", {
        let sender = sender.clone();
        move || channel::read_hub(io::stdin().lock(), sender)
    })?;
    // La versione si legge all'avvio, ma l'hello non attende il processo.
    let version_deadline = Instant::now() + discovery::CHILD_BUDGET;
    let probe = ChildSpec {
        program: config.claude.clone(),
        home: config.home.clone(),
    };
    let version_sender = sender.clone();
    spawn("totum-cc-version", move || {
        channel::probe_version(probe, version_sender);
    })?;
    let mut adapter = Adapter {
        peer: Peer::new(),
        table,
        requests: Requests::new(config.decision_timeout),
        inputs: InputRequests::new(config.decision_timeout, config.input_confirm),
        held: HeldPermissions::new(config.held_permission),
        handshaken: false,
        channels: BTreeMap::new(),
        seen_channels: BTreeSet::new(),
        root,
        child: ChildSpec {
            program: config.claude,
            home: config.home,
        },
        events,
        hooks: sender,
        inbox: VecDeque::new(),
        closed: false,
        runtime_version: None,
        version_deadline,
        _socket: socket,
        _channel: channel,
    };
    adapter.handshake()?;
    let result = adapter.serve();
    // All'arresto ogni connessione aperta si chiude senza decisione. Basta
    // rilasciare le richieste: una connessione si chiude appena viene
    // rilasciata la richiesta che la tiene.
    drop(adapter.requests);
    drop(adapter.inputs);
    // Anche le richieste trattenute si chiudono senza decisione: l'hook
    // ricade sul proprio dialogo (M7-C1).
    drop(adapter.held);
    // Anche le connessioni del canale si chiudono senza eventi: il rilascio
    // comanda al thread e lui termina.
    drop(adapter.channels);
    result
}

/// Avvia un thread nominato; un fallimento è un guasto dell'adapter.
fn spawn(name: &str, body: impl FnOnce() + Send + 'static) -> Result<(), Exit> {
    thread::Builder::new()
        .name(name.to_owned())
        .spawn(body)
        .map(|_| ())
        .map_err(|_| Exit::fatal("avvio di un thread interno fallito"))
}

/// Come una richiesta di input consegna la `reply`: il canale della
/// conversazione (M6.1) o il resume sotto PTY di una sessione background
/// (M6.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputTransport {
    Channel,
    Resume,
}

/// Lo stato dell'adapter: il canale dell'hub e degli hook, la tabella delle
/// sessioni, le richieste e la superficie C.
struct Adapter {
    peer: Peer,
    table: SessionTable,
    requests: Requests,
    /// Le richieste di input aperte (M6.1).
    inputs: InputRequests,
    /// Le richieste di approvazione trattenute fino al collegamento della
    /// sessione (M7-C1).
    held: HeldPermissions,
    /// `hubHello` è arrivato: da qui un avviso di discovery può partire.
    handshaken: bool,
    /// Connessioni del canale aperte, per conversazione (M6.1).
    channels: BTreeMap<String, ChannelConnection>,
    /// Conversazioni che hanno già aperto un canale in questa vita: una
    /// seconda connessione per la stessa conversazione si chiude subito.
    seen_channels: BTreeSet<String>,
    root: ObserveRoot,
    child: ChildSpec,
    events: Receiver<Event>,
    /// Mittitore per i thread delle connessioni tenute aperte.
    hooks: Sender<Event>,
    /// Messaggi dell'hub rinviati durante un'attesa, in ordine di arrivo.
    inbox: VecDeque<Event>,
    /// Il canale degli eventi non ha più mittitori: non arriverà altro.
    closed: bool,
    runtime_version: Option<String>,
    version_deadline: Instant,
    /// Il file del socket degli hook, rimosso all'uscita.
    _socket: hook_socket::SocketGuard,
    /// Il file del socket del canale, rimosso all'uscita.
    _channel: Option<channel_socket::SocketGuard>,
}

impl Adapter {
    /// Manda `adapterHello`, attende `hubHello` e ne verifica la coerenza.
    fn handshake(&mut self) -> Result<(), Exit> {
        let instance = AdapterInstanceId::new(format!("claude-code.{}", process::id()))
            .map_err(|_| Exit::internal("adapterInstanceId"))?;
        let hello = self.table.hello(instance);
        self.peer
            .send(AdapterMessage::AdapterHello(hello.clone()))?;
        loop {
            match self.pump(None)? {
                Some(Event::Version(version)) => self.runtime_version = Some(version),
                Some(Event::Hub(Ok(AdapterMessage::HubHello(hub)))) => {
                    hello.verify_hub_hello(&hub).map_err(|error| {
                        Exit::fatal(format!(
                            "hubHello non coerente con l'adapter: {:?}",
                            error.code
                        ))
                    })?;
                    self.handshaken = true;
                    // Le richieste trattenute durante l'handshake avvisano
                    // soltanto ora: prima di `hubHello` un avviso non avrebbe
                    // senso (M7-C1).
                    self.hint_held()?;
                    return Ok(());
                }
                Some(Event::Hub(Ok(other))) => {
                    return Err(Exit::fatal(format!(
                        "il primo messaggio dell'hub deve essere hubHello, ricevuto {}",
                        other.message_type().wire_name()
                    )));
                }
                Some(Event::Hub(Err(fault))) => return fault.exit(),
                // `pump` serve hook, connessioni, canale e sender del resume
                // da sé: qui non devono arrivare.
                Some(
                    Event::Hook(_) | Event::Connection(_) | Event::Channel(_) | Event::Resume(_),
                ) => {
                    return Err(Exit::internal("evento degli hook oltre `pump`"));
                }
                None => {
                    return Err(Exit::fatal(
                        "il canale dell'hub si è chiuso prima di hubHello",
                    ));
                }
            }
        }
    }

    /// Il ciclo principale: un evento alla volta, nell'ordine di arrivo, e in
    /// attesa soltanto fino alla scadenza della richiesta più urgente.
    fn serve(&mut self) -> Result<(), Exit> {
        loop {
            match self.pump(self.requests.time_to_next_deadline())? {
                Some(Event::Version(version)) => self.runtime_version = Some(version),
                Some(Event::Hub(Err(fault))) => return fault.exit(),
                Some(Event::Hub(Ok(message))) => match message {
                    AdapterMessage::Discover(request) => self.discover(request)?,
                    AdapterMessage::Attach(attach) => {
                        self.table.attach(&attach.session_id);
                        // Un `Stop` arrivato prima del collegamento apre ora
                        // la richiesta di input (M6.2). Il segnale passa come
                        // gli altri: emette l'evento che dà alla richiesta la
                        // sua revisione e, se serve, l'avviso di discovery.
                        if let Some((cc_session_id, pid)) =
                            self.table.take_attached_stop(&attach.session_id)
                        {
                            let effect = state::hook_effect("Stop", None, None);
                            let outcome = self.table.apply_signal(&cc_session_id, pid, effect);
                            self.emit(&outcome)?;
                            self.open_input_for(
                                &cc_session_id,
                                pid,
                                &outcome,
                                InputTransport::Resume,
                            )?;
                        }
                        // Le richieste di approvazione trattenute di questa
                        // esecuzione partono ora, se l'hook attende ancora una
                        // decisione (M7-C1).
                        self.publish_held(&attach.session_id)?;
                    }
                    AdapterMessage::Detach(detach) => self.detach(&detach.session_id)?,
                    AdapterMessage::Operation(operation) => self.decide(operation)?,
                    AdapterMessage::Ping(ping) => {
                        self.peer
                            .send(AdapterMessage::Pong(Pong { nonce: ping.nonce }))?;
                    }
                    AdapterMessage::Shutdown(_) => return Ok(()),
                    other => {
                        return Err(Exit::fatal(format!(
                            "messaggio inatteso dell'hub: {}",
                            other.message_type().wire_name()
                        )));
                    }
                },
                // Nessun evento: è passata la scadenza di una richiesta, che
                // `pump` ha già chiuso. Lo si capisce dal canale, non dal
                // limite calcolato prima: una richiesta aperta in questo stesso
                // ciclo porta la propria scadenza nell'attesa.
                None if self.closed => {
                    return Err(Exit::fatal(
                        "il canale degli eventi si è chiuso senza un messaggio dell'hub",
                    ));
                }
                None => {}
                // `pump` serve hook, connessioni, canale e sender del resume
                // da sé: qui non devono arrivare.
                Some(
                    Event::Hook(_) | Event::Connection(_) | Event::Channel(_) | Event::Resume(_),
                ) => {
                    return Err(Exit::internal("evento degli hook oltre `pump`"));
                }
            }
        }
    }

    /// Esegue `claude agents --json --cwd <radice>` e risponde con
    /// `discoveryResult` con lo stesso `discoveryId`.
    ///
    /// Mentre il figlio corre si servono i segnali degli hook; un `shutdown`
    /// o un guasto dell'hub interrompono l'attesa e il figlio viene terminato.
    fn discover(&mut self, request: Discover) -> Result<(), Exit> {
        let agents = discovery::agents_args(self.root.path());
        let spec = self.child.clone();
        let outcome = child::run(
            &spec,
            &agents,
            discovery::CHILD_BUDGET,
            discovery::AGENTS_STDOUT_LIMIT,
            || self.child_tick(),
        )?;
        let outcome = match outcome {
            ChildResult::Stdout(stdout) => match discovery::parse_agents(&stdout, &self.root) {
                Some(listed) => DiscoveryOutcome::Listed(listed),
                // Uscita con 0 ma JSON non valido: come un fallimento.
                None => DiscoveryOutcome::Failed,
            },
            ChildResult::Failed => DiscoveryOutcome::Failed,
            // L'evento che ha interrotto l'attesa è in testa alla coda.
            ChildResult::Aborted => return Ok(()),
        };
        // I segnali arrivati mentre il figlio correvano valgono per questo
        // risultato.
        if self.child_tick()? == Control::Stop {
            return Ok(());
        }
        let Some(version) = self.runtime_version()? else {
            return Ok(());
        };
        let result = self
            .table
            .discovery_result(request.discovery_id, outcome, &version);
        // Una sessione che questa discovery non elenca più, dopo averla
        // elencata, è scomparsa: per l'hub non è più collegata. Le sue
        // richieste aperte si chiudono senza decisione e senza
        // `requestResolved`, che l'hub riceverebbe per una sessione che non
        // è più sua; la richiesta scade da sé, per l'hub, alla scadenza
        // dichiarata.
        for session_id in self.table.take_vanished() {
            self.requests.drop_session(&session_id);
            self.inputs.drop_session(&session_id);
        }
        // Un'esecuzione che questo risultato non elenca più, o che è conclusa,
        // non potrà essere collegata: le sue richieste trattenute si scartano
        // e le connessioni si chiudono senza decisione (M7-C1).
        let table = &self.table;
        self.held
            .retain_attachable(|cc_session_id, pid| table.may_attach(cc_session_id, pid));
        // Le richieste trattenute delle sessioni per cui questo risultato
        // dichiara le capability delle approvazioni partono subito dopo di
        // esso, nell'ordine di apertura: prima l'hub non le avrebbe
        // accettate (specifica, «Richiesta trattenuta»).
        let released: Vec<SessionId> = result
            .sessions
            .iter()
            .filter(|session| declares_approvals(session))
            .map(|session| session.session_id.clone())
            .collect();
        let reported_input: BTreeSet<SessionId> = result
            .sessions
            .iter()
            .filter(|session| declares_input(session))
            .map(|session| session.session_id.clone())
            .collect();
        // Le richieste di input delle sessioni che questo risultato non
        // dichiara più con `receiveInput` e `reply` si chiudono **prima** del
        // risultato: l'hub deve apprenderlo, e dopo non le attribuirebbe più
        // alla sessione (M6.1).
        for close in self.inputs.close_unannounced(&reported_input) {
            self.resolved(close)?;
        }
        self.peer.send(AdapterMessage::DiscoveryResult(result))?;
        for session_id in released {
            for raised in self.requests.release(&session_id) {
                self.peer.send(AdapterMessage::RequestRaised(raised))?;
            }
        }
        // Le richieste di input trattenute delle sessioni che il risultato ha
        // riportato con `receiveInput` e `reply` partono subito dopo, come le
        // approvazioni.
        for raised in self.inputs.release(&reported_input) {
            self.peer.send(AdapterMessage::RequestRaised(raised))?;
        }
        Ok(())
    }

    /// Una cornice dal socket degli hook: un evento ordinario oppure una
    /// richiesta di approvazione con la sua connessione ancora aperta.
    fn hook(&mut self, frame: HookFrame) -> Result<(), Exit> {
        match frame {
            HookFrame::Signal(frame) => self.signal(frame),
            HookFrame::Request(frame, stream) => self.permission_request(frame, stream),
        }
    }

    /// Applica un segnale di hook ed emette ciò che produce: gli eventi delle
    /// sessioni collegate e, se il segnale ha reso pronta un'esecuzione che
    /// l'hub non conosce ancora come tale, l'avviso di discovery che li segue
    /// (M5.1).
    fn signal(&mut self, frame: SignalFrame) -> Result<(), Exit> {
        // Garanzia 1: un segnale con `cwd` fuori dalla radice si scarta, anche
        // se `sessionId` e `pid` corrispondono a un'esecuzione nota.
        if self.root.admit(&frame.cwd).is_none() {
            return Ok(());
        }
        let effect = state::hook_effect(
            &frame.event,
            frame.notification_type.as_deref(),
            frame.reason.as_deref(),
        );
        // `PreToolUse` e `Notification` non chiudono le richieste: con
        // strumenti in parallelo possono arrivare mentre il dialogo è aperto.
        let closes_requests = state::closes_requests(&frame.event);
        let outcome = self
            .table
            .apply_signal(&frame.session_id, frame.pid, effect);
        self.emit(&outcome)?;
        // Un'esecuzione che non può più essere collegata — il segnale l'ha
        // conclusa — non trattiene più nulla: le connessioni delle sue
        // richieste si chiudono senza decisione (M7-C1).
        if !self.table.may_attach(&frame.session_id, frame.pid) {
            self.held.drop_execution(&frame.session_id, frame.pid);
        }
        // `requestResolved` segue l'eventuale `sessionEvent` dello stesso
        // segnale.
        if closes_requests && let Some(session_id) = &outcome.session_id {
            let closed = self
                .requests
                .resolve_session(session_id, RequestResolution::Applied);
            for close in closed {
                self.resolved(close)?;
            }
        }
        // C2: un evento post-strumento con l'impronta dell'azione appena
        // approvata prova che il runtime l'ha eseguita. La correzione segue
        // lo spazzamento delle richieste aperte: quella in attesa è già
        // chiusa per le decisioni, non per l'effetto.
        if let (Some(digest), Some(session_id)) = (&frame.digest, &outcome.session_id)
            && let Some(close) = self.requests.note_effect(session_id, digest)
        {
            self.resolved(close)?;
        }
        // Richieste di input (M6.1): un'attività successiva del runtime chiude
        // localmente, un effetto osservabile conferma il testo consegnato.
        let emissions = self.inputs.note_signal(
            &frame.session_id,
            frame.pid,
            state::closes_input_requests(&frame.event),
            state::confirms_input(&frame.event),
        );
        for emission in emissions {
            self.emit_emission(emission)?;
        }
        // Un `idle_prompt` con un canale aperto apre una richiesta di input
        // (M6.1); il `Stop` di una sessione background di Totum la apre per la
        // consegna tramite resume (M6.2). Se al segnale l'esecuzione non è
        // ancora nota come background di Totum o la sua sessione non è
        // collegata, il `Stop` si ricorda e la richiesta si apre al
        // collegamento: il segnale non si ripete.
        if state::opens_input(&frame.event, frame.notification_type.as_deref()) {
            self.open_input(&frame, &outcome, InputTransport::Channel)?;
        } else if state::opens_background_input(&frame.event) {
            if self
                .table
                .background_cwd(&frame.session_id, frame.pid)
                .is_some()
                && outcome.attached
            {
                self.open_input(&frame, &outcome, InputTransport::Resume)?;
            } else if outcome.session_id.is_none()
                || self
                    .table
                    .background_cwd(&frame.session_id, frame.pid)
                    .is_some()
            {
                self.table.note_stop(&frame.session_id, frame.pid);
            }
        } else if matches!(frame.event.as_str(), "UserPromptSubmit" | "SessionEnd") {
            // Un nuovo turno o la fine della sessione rendono stantio un
            // `Stop` ricordato.
            self.table.clear_stop(&frame.session_id, frame.pid);
        }
        Ok(())
    }

    /// Apre una richiesta di input per un `idle_prompt` di un'esecuzione
    /// collegata con un canale aperto (M6.1) o per il `Stop` di una sessione
    /// background di Totum (M6.2). Se l'ultimo risultato non ha ancora
    /// riportato all'hub `receiveInput` e `reply`, la richiesta si trattiene e
    /// parte con quel risultato, come le approvazioni.
    fn open_input(
        &mut self,
        frame: &SignalFrame,
        outcome: &SignalOutcome,
        transport: InputTransport,
    ) -> Result<(), Exit> {
        self.open_input_for(&frame.session_id, frame.pid, outcome, transport)
    }

    /// Come [`Self::open_input`], con l'esecuzione indicata invece che dalla
    /// cornice: la richiesta di un `Stop` ricordato si apre al collegamento.
    fn open_input_for(
        &mut self,
        cc_session_id: &str,
        pid: u32,
        outcome: &SignalOutcome,
        transport: InputTransport,
    ) -> Result<(), Exit> {
        let (Some(session_id), true) = (outcome.session_id.clone(), outcome.attached) else {
            return Ok(());
        };
        // Senza canale la richiesta si apre soltanto per una sessione che il
        // resume può raggiungere.
        if transport == InputTransport::Channel && !self.channels.contains_key(cc_session_id) {
            return Ok(());
        }
        let timeout = self.requests.timeout();
        // L'istante dell'apertura più la scadenza della decisione.
        let expires_at_unix_ms =
            unix_millis().saturating_add(u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX));
        let raised = self
            .inputs
            .open(
                session_id,
                cc_session_id,
                pid,
                outcome.revision,
                Instant::now(),
                expires_at_unix_ms,
            )
            .map_err(|_| Exit::internal("requestId di input"))?;
        let Some(raised) = raised else {
            return Ok(());
        };
        if self.table.inputs_reported(&raised.session_id) {
            self.peer.send(AdapterMessage::RequestRaised(raised))
        } else {
            self.inputs.hold(raised);
            Ok(())
        }
    }

    /// `PermissionRequest` di un'esecuzione: aggiorna lo stato e, se la
    /// sessione è collegata, apre la richiesta e la segnala all'hub, subito
    /// oppure — se l'ultima discovery non gli ha ancora riportato le
    /// capability delle approvazioni — trattenendola fino al risultato che le
    /// riporta. Da M5.1, quando la richiesta è il primo segnale
    /// dell'esecuzione, è lo stesso segnale a portare all'hub il
    /// `discoveryHint`: quel risultato arriva presto, senza attendere
    /// l'intervallo della discovery periodica. Da M7-C1, se la sessione non è
    /// collegata ma l'esecuzione può ancora esserlo, la richiesta si trattiene
    /// fino all'`Attach`, con il suo avviso. In ogni altro caso (esecuzione
    /// conclusa o scomparsa, `cwd` fuori radice) la connessione si chiude
    /// subito, senza decisione.
    fn permission_request(&mut self, frame: RequestFrame, stream: UnixStream) -> Result<(), Exit> {
        // Garanzia 1, come per ogni segnale.
        if self.root.admit(&frame.cwd).is_none() {
            return Ok(());
        }
        let arrived = Instant::now();
        let arrived_unix_ms = unix_millis();
        let outcome = self.table.apply_signal(
            &frame.session_id,
            frame.pid,
            SignalEffect::State(SessionState::Approval),
        );
        self.emit(&outcome)?;
        // `PermissionRequest` è già una risposta dell'utente al terminale:
        // chiude localmente le richieste di input della stessa esecuzione
        // (M6.1).
        let emissions = self.inputs.note_signal(
            &frame.session_id,
            frame.pid,
            state::closes_input_requests(&frame.event),
            state::confirms_input(&frame.event),
        );
        for emission in emissions {
            self.emit_emission(emission)?;
        }
        // Sessione non collegata o conclusa: lo stato segue comunque il
        // segnale, ma senza `attach` non c'è nessuno a decidere.
        if !outcome.attached {
            // M7-C1: se l'esecuzione può ancora essere collegata, la richiesta
            // si trattiene fino all'`Attach`. L'avviso è dovuto soltanto se né
            // il segnale (M5.1) né un passaggio precedente della stessa
            // esecuzione l'hanno già portato.
            if self.table.may_attach(&frame.session_id, frame.pid) {
                let hint =
                    if outcome.hint || self.table.already_hinted(&frame.session_id, frame.pid) {
                        None
                    } else {
                        hint_id(outcome.session_id.as_ref(), &frame.session_id)
                    };
                self.held.note(Held {
                    frame,
                    stream,
                    arrived,
                    arrived_unix_ms,
                    hint,
                });
                self.hint_held()?;
            }
            return Ok(());
        }
        let Some(session_id) = outcome.session_id else {
            return Ok(());
        };
        self.raise_approval(
            session_id,
            outcome.revision,
            frame,
            stream,
            arrived,
            arrived_unix_ms,
        )
    }

    /// Apre la richiesta di approvazione di una sessione collegata e la
    /// segnala all'hub, subito oppure trattenendola fino al risultato che
    /// dichiara le capability delle approvazioni (M5). `opened` è l'istante
    /// da cui conta la scadenza della decisione: per una richiesta trattenuta
    /// fino al collegamento è il suo arrivo (M7-C1).
    fn raise_approval(
        &mut self,
        session_id: SessionId,
        revision: u64,
        frame: RequestFrame,
        stream: UnixStream,
        opened: Instant,
        opened_unix_ms: u64,
    ) -> Result<(), Exit> {
        let timeout = self.requests.timeout();
        // L'istante dell'apertura più la scadenza della decisione.
        let expires_at_unix_ms =
            opened_unix_ms.saturating_add(u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX));
        let hooks = self.hooks.clone();
        let request_id = self
            .requests
            .open(
                session_id.clone(),
                opened,
                frame.action.digest.clone(),
                |request_id| {
                    // Il thread tiene aperta la connessione e riferisce come va a
                    // finire; se non parte, la richiesta non si apre.
                    Connection::spawn(stream, request_id, move |event| {
                        let _ = hooks.send(Event::Connection(event));
                    })
                    .ok()
                },
            )
            .map_err(|_| Exit::internal("requestId"))?;
        let Some(request_id) = request_id else {
            return Ok(());
        };
        let raised = RequestRaised {
            session_id,
            // Quella dell'evento `approval` appena emesso, o l'ultima.
            session_revision: revision,
            request_id,
            kind: RequestKind::Approval,
            action: StructuredAction {
                description: frame.action.description,
                digest: frame.action.digest,
            },
            explanation: None,
            expires_at_unix_ms: Some(expires_at_unix_ms),
            reported_risk: None,
        };
        if self.table.approvals_reported(&raised.session_id) {
            self.peer.send(AdapterMessage::RequestRaised(raised))
        } else {
            // Richiesta trattenuta: l'ultima discovery non ha riportato
            // all'hub le capability delle approvazioni per la sessione, e una
            // `requestRaised` ora sarebbe di provenienza non verificata.
            // Parte con la discovery che le riporta.
            self.requests.hold(raised);
            Ok(())
        }
    }

    /// Pubblica le richieste di approvazione trattenute dell'esecuzione che
    /// `session_id` ha appena collegato (M7-C1). Una richiesta il cui hook
    /// non attende più una decisione, o la cui scadenza della decisione è già
    /// passata, si scarta in silenzio: nessuna richiesta, nessun messaggio.
    /// Le altre riapplicano il segnale `approval` — l'evento che dà loro la
    /// revisione — e partono secondo la regola di M5.
    fn publish_held(&mut self, session_id: &SessionId) -> Result<(), Exit> {
        let Some((cc_session_id, pid)) = self.table.attached_execution(session_id) else {
            return Ok(());
        };
        let taken = self.held.take_execution(&cc_session_id, pid);
        if taken.is_empty() {
            return Ok(());
        }
        let now = Instant::now();
        let timeout = self.requests.timeout();
        for mut request in taken {
            // I due controlli precedono il segnale: un hook che non attende
            // più, o una decisione che sarebbe comunque scaduta, non devono
            // produrre nemmeno un evento.
            if !hook_socket::waits(&mut request.stream) {
                continue;
            }
            if request
                .arrived
                .checked_add(timeout)
                .is_some_and(|deadline| deadline <= now)
            {
                continue;
            }
            let outcome = self.table.apply_signal(
                &request.frame.session_id,
                request.frame.pid,
                SignalEffect::State(SessionState::Approval),
            );
            self.emit(&outcome)?;
            if !outcome.attached {
                continue;
            }
            let Some(raised_session) = outcome.session_id else {
                continue;
            };
            self.raise_approval(
                raised_session,
                outcome.revision,
                request.frame,
                request.stream,
                request.arrived,
                request.arrived_unix_ms,
            )?;
        }
        Ok(())
    }

    /// Manda gli avvisi di discovery ancora dovuti dalle richieste trattenute
    /// (M7-C1). Prima di `hubHello` non parte nulla.
    fn hint_held(&mut self) -> Result<(), Exit> {
        if !self.handshaken {
            return Ok(());
        }
        for session_id in self.held.take_hints() {
            self.peer
                .send(AdapterMessage::DiscoveryHint(discovery_hint(&session_id)))?;
        }
        Ok(())
    }

    /// L'esito di una connessione tenuta aperta, dal thread che la possiede.
    /// Una richiesta aperta da cui l'hook è andato via si chiude localmente;
    /// una richiesta decisa riceve sempre l'esito della sua operazione, anche
    /// quando l'hook se n'è andato con la decisione ancora in coda.
    fn connection(&mut self, event: ConnectionEvent) -> Result<(), Exit> {
        match self.requests.on_connection(event) {
            Some(Emission::Resolved(close)) => self.resolved(close),
            Some(Emission::Result(operation_id, outcome)) => {
                self.operation_result(operation_id, outcome)
            }
            None => Ok(()),
        }
    }

    /// Un evento del canale di Claude Code (M6.1).
    fn channel(&mut self, event: ChannelEvent) -> Result<(), Exit> {
        match event {
            ChannelEvent::Hello {
                cc_session_id,
                connection,
            } => {
                // Una seconda connessione per la stessa conversazione si
                // chiude subito, anche dopo che la prima è andata via: il
                // rilascio comanda al thread e lui termina senza eventi.
                if !self.seen_channels.insert(cc_session_id.clone()) {
                    return Ok(());
                }
                self.channels.insert(cc_session_id.clone(), connection);
                // Le sessioni di questa conversazione che l'ultimo risultato
                // ha riportato senza `receiveInput` ricevono l'avviso che
                // sollecita la discovery successiva.
                for session_id in self.table.channel_connected(&cc_session_id) {
                    self.peer
                        .send(AdapterMessage::DiscoveryHint(discovery_hint(&session_id)))?;
                }
                Ok(())
            }
            ChannelEvent::Outcome { request_id, status } => {
                let emission = match status {
                    OutcomeStatus::Written => self.inputs.note_written(&request_id, Instant::now()),
                    OutcomeStatus::Refused => self.inputs.note_refused(&request_id),
                };
                match emission {
                    Some(emission) => self.emit_emission(emission),
                    None => Ok(()),
                }
            }
            ChannelEvent::Unwritten { request_id } => match self.inputs.note_unwritten(&request_id)
            {
                Some(emission) => self.emit_emission(emission),
                None => Ok(()),
            },
            ChannelEvent::Closed { cc_session_id } => {
                self.channels.remove(&cc_session_id);
                self.table.channel_disconnected(&cc_session_id);
                // Le richieste aperte e note all'hub si chiudono subito: il
                // canale è andato via e non arriverà più un testo.
                for emission in self.inputs.note_channel_closed(&cc_session_id) {
                    self.emit_emission(emission)?;
                }
                Ok(())
            }
        }
    }

    /// `approve` o `reject` dell'hub per una richiesta di approvazione,
    /// consegnati all'hook; `reply` per una richiesta di input, consegnata al
    /// canale (M6.1); `stop` non è offerto.
    fn decide(&mut self, operation: Operation) -> Result<(), Exit> {
        let (request_id, decision) = match &operation.operation {
            OperationBody::Approve { request_id, .. } => (request_id, Decision::Allow),
            OperationBody::Reject {
                request_id, reason, ..
            } => (
                request_id,
                Decision::Deny {
                    message: reason.clone(),
                },
            ),
            OperationBody::Reply { request_id, text } => {
                return self.reply(&operation, request_id, text);
            }
            OperationBody::Stop => return self.unsupported(&operation, "stop"),
        };
        // Una decisione di approvazione per una richiesta di input ha il tipo
        // sbagliato (M6.1).
        if self.requests.find(request_id).is_none() && self.inputs.find(request_id).is_some() {
            return self.refuse(
                &operation,
                ErrorCode::InvalidPayload,
                "the decision kind does not match the request kind",
            );
        }
        // `requestRevision` non si verifica: la revisione della richiesta è
        // dell'hub.
        let refusal = match self.requests.find(request_id) {
            Some((session_id, _)) if session_id != operation.session_id => Some((
                ErrorCode::InvalidPayload,
                "operation sessionId does not match the session of the request",
            )),
            Some((_, View::Open)) => None,
            Some((_, View::Closed(reason))) => Some((reason.rejection(), reason.detail())),
            // Sconosciuta, trattenuta oppure già decisa: una decisione che
            // arriva per una richiesta che l'hub non conosce, o che arriva
            // tardi.
            Some((_, View::Held | View::Decided)) | None => {
                Some((ErrorCode::AlreadyResolved, ClosedReason::Resolved.detail()))
            }
        };
        if let Some((code, detail)) = refusal {
            return self.refuse(&operation, code, detail);
        }
        self.peer
            .send(AdapterMessage::OperationAccepted(OperationAccepted {
                operation_id: operation.operation_id.clone(),
            }))?;
        // Da qui la richiesta non è più aperta: nessuna chiusura locale la
        // tocca, e l'esito arriverà con la connessione.
        let allow = matches!(decision, Decision::Allow);
        let delivered = match self
            .requests
            .accept(request_id, operation.operation_id, allow)
        {
            Some(connection) => connection.decide(DecisionFrame::new(&decision)).is_ok(),
            None => false,
        };
        if !delivered {
            // La connessione non c'è più e la decisione non è stata scritta:
            // l'operazione accettata riceve subito il suo esito, perché il
            // thread della connessione non riferirà più nulla.
            if let Some((operation_id, _session_id)) = self.requests.settle(request_id, false) {
                self.operation_result(
                    operation_id,
                    OperationOutcome::OutcomeUnknown {
                        reason: UnknownOutcomeReason::ConnectionLost,
                    },
                )?;
            }
        }
        Ok(())
    }

    /// La `reply` dell'hub per una richiesta di input (M6.1/M6.2): accettata
    /// e consegnata al canale o, per una sessione background senza canale,
    /// avviata tramite `claude --resume` sotto PTY; altrimenti rifiutata. Su
    /// una richiesta di approvazione ha il tipo sbagliato.
    fn reply(
        &mut self,
        operation: &Operation,
        request_id: &RequestId,
        text: &str,
    ) -> Result<(), Exit> {
        if self.inputs.find(request_id).is_none() && self.requests.find(request_id).is_some() {
            return self.refuse(
                operation,
                ErrorCode::InvalidPayload,
                "the decision kind does not match the request kind",
            );
        }
        let refusal = match self.inputs.find(request_id) {
            Some((session_id, _)) if session_id != operation.session_id => Some((
                ErrorCode::InvalidPayload,
                "operation sessionId does not match the session of the request",
            )),
            Some((_, View::Open)) => None,
            Some((_, View::Closed(reason))) => Some((reason.rejection(), reason.detail())),
            // Trattenuta, già decisa o sconosciuta: una `reply` che arriva
            // tardi o per una richiesta che l'hub non conosce.
            Some((_, View::Held | View::Decided)) | None => {
                Some((ErrorCode::AlreadyResolved, ClosedReason::Resolved.detail()))
            }
        };
        if let Some((code, detail)) = refusal {
            return self.refuse(operation, code, detail);
        }
        let execution = self.inputs.execution_of(request_id);
        // La finestra dell'esito dipende dal trasporto: il sender del resume
        // può vivere fino a `pty::RUN_LIMIT`, e un sender che consegna al
        // limite non deve diventare «incerto» mentre sta ancora consegnando
        // (rilievo M1 della revisione dell'8 dicembre 2026).
        let channel_open = execution
            .as_ref()
            .is_some_and(|(cc_session_id, _)| self.channels.contains_key(cc_session_id));
        let budget = if channel_open {
            input_requests::OUTCOME_BUDGET
        } else {
            resume::OUTCOME_BUDGET
        };
        self.peer
            .send(AdapterMessage::OperationAccepted(OperationAccepted {
                operation_id: operation.operation_id.clone(),
            }))?;
        // Da qui la richiesta non è più aperta: la consegna è l'unica strada
        // per il suo esito.
        let accepted = self.inputs.accept(
            request_id,
            operation.operation_id.clone(),
            Instant::now(),
            budget,
        );
        let Some(cc_session_id) = accepted else {
            // Non può accadere dopo `View::Open`; l'operazione accettata non
            // resta comunque senza esito.
            return self.operation_result(
                operation.operation_id.clone(),
                OperationOutcome::OutcomeUnknown {
                    reason: UnknownOutcomeReason::ConnectionLost,
                },
            );
        };
        let delivered = match self.channels.get(&cc_session_id) {
            Some(channel) => channel.deliver(request_id, text),
            None => match execution {
                Some((cc_session_id, pid)) => {
                    self.start_resume(request_id, &cc_session_id, pid, text)
                }
                None => false,
            },
        };
        if !delivered {
            // Il testo non è partito: l'operazione accettata riceve subito il
            // suo esito certo (canale chiuso, sender del resume non avviato).
            let emission = if channel_open {
                self.inputs.note_unwritten(request_id)
            } else {
                self.inputs.note_undelivered(request_id)
            };
            if let Some(Emission::Result(operation_id, outcome)) = emission {
                return self.operation_result(operation_id, outcome);
            }
        }
        Ok(())
    }

    /// Avvia `claude --resume` sotto PTY per una sessione background (M6.2).
    /// Il sender riferisce con [`Event::Resume`]; `false` se la sessione non
    /// ha più una directory di ripresa o il thread non parte, e allora
    /// l'operazione accettata riceve subito il rifiuto certo.
    fn start_resume(
        &mut self,
        request_id: &RequestId,
        cc_session_id: &str,
        pid: u32,
        text: &str,
    ) -> bool {
        let Some(cwd) = self.table.background_cwd(cc_session_id, pid) else {
            return false;
        };
        let program = self.child.program.clone();
        let home = self.child.home.clone();
        let args = resume::args(cc_session_id, text);
        let request_id = request_id.clone();
        let events = self.hooks.clone();
        thread::Builder::new()
            .name("totum-cc-resume".to_owned())
            .spawn(move || {
                if let Some(report) = resume::deliver(&program, &args, &cwd, home.as_deref()) {
                    let _ = events.send(Event::Resume(ResumeEvent { request_id, report }));
                }
            })
            .is_ok()
    }

    /// L'esito del sender del resume (M6.2): le stesse classi del canale.
    fn resume_outcome(&mut self, event: ResumeEvent) -> Result<(), Exit> {
        let emission = match event.report {
            ResumeReport::Written => self.inputs.note_written(&event.request_id, Instant::now()),
            ResumeReport::Refused => self.inputs.note_undelivered(&event.request_id),
        };
        match emission {
            Some(emission) => self.emit_emission(emission),
            None => Ok(()),
        }
    }

    /// L'esito di un'operazione accettata, una volta sola per operazione: il
    /// giro dell'hub si chiude con `operationResult`, mai con un
    /// `requestResolved`.
    fn operation_result(
        &mut self,
        operation_id: OperationId,
        outcome: OperationOutcome,
    ) -> Result<(), Exit> {
        self.peer
            .send(AdapterMessage::OperationResult(OperationResult {
                operation_id,
                outcome,
            }))
    }

    /// Un'operazione per una capability che l'adapter non offre: rifiutata
    /// subito, prima di raggiungere il runtime.
    fn unsupported(&mut self, operation: &Operation, capability: &str) -> Result<(), Exit> {
        self.refuse(
            operation,
            ErrorCode::UnsupportedCapability,
            &format!("capability `{capability}` is not declared by totum-adapter-claude-code"),
        )
    }

    fn refuse(&mut self, operation: &Operation, code: ErrorCode, detail: &str) -> Result<(), Exit> {
        let error = ProtocolError::new(code, false).with_detail(detail);
        self.peer
            .send(AdapterMessage::OperationRejected(OperationRejected {
                operation_id: operation.operation_id.clone(),
                error,
            }))
    }

    /// Scollega una sessione: non produce più eventi ma continua a seguire i
    /// segnali. Le sue richieste aperte — trattenute comprese — si chiudono
    /// **senza** `requestResolved` e le connessioni senza decisione: l'hub
    /// toglie la sessione dai collegati prima di inviare `detach`, e un avviso
    /// per quella sessione arriverebbe come di provenienza non verificata.
    /// Una decisione successiva riceve `alreadyResolved`.
    fn detach(&mut self, session_id: &SessionId) -> Result<(), Exit> {
        self.table.detach(session_id);
        self.requests.detach_session(session_id);
        self.inputs.detach_session(session_id);
        Ok(())
    }

    /// Chiude le richieste la cui decisione è scaduta e scarta le trattenute
    /// scadute.
    fn expire_due(&mut self) -> Result<(), Exit> {
        let now = Instant::now();
        // Una trattenuta scaduta si scarta: la connessione si chiude senza
        // decisione e l'hook ricade sul proprio dialogo (M7-C1).
        self.held.expire(now);
        for close in self.requests.expire(now) {
            self.resolved(close)?;
        }
        for emission in self.inputs.expire(now) {
            self.emit_emission(emission)?;
        }
        Ok(())
    }

    /// Emette, nell'ordine, i messaggi che un segnale ha prodotto
    /// ([`produced`]).
    fn emit(&mut self, outcome: &SignalOutcome) -> Result<(), Exit> {
        for message in produced(outcome) {
            self.peer.send(message)?;
        }
        Ok(())
    }

    /// Ciò che una richiesta di input ha prodotto (M6.1): una chiusura
    /// locale o l'esito di un'operazione, nello stesso formato delle
    /// approvazioni.
    fn emit_emission(&mut self, emission: Emission) -> Result<(), Exit> {
        match emission {
            Emission::Resolved(close) => self.resolved(close),
            Emission::Result(operation_id, outcome) => self.operation_result(operation_id, outcome),
        }
    }

    /// Una richiesta chiusa localmente: l'hub lo apprende con
    /// `requestResolved`, senza un esito di consegna.
    fn resolved(&mut self, close: LocalClose) -> Result<(), Exit> {
        self.peer
            .send(AdapterMessage::RequestResolved(RequestResolved {
                session_id: close.session_id,
                request_id: close.request_id,
                resolution: close.resolution,
            }))
    }
}

/// Millisecondi Unix dell'istante corrente; zero se l'orologio precede l'epoca.
fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// I messaggi che un segnale ha prodotto, nell'ordine in cui partono: gli
/// eventi delle sessioni collegate, poi — se il segnale ha reso pronta
/// un'esecuzione che l'ultimo risultato di discovery aveva riportato all'hub
/// senza le capability delle approvazioni — il `discoveryHint` che sollecita
/// la discovery successiva (M5.1). L'avviso segue sempre gli eventi dello
/// stesso segnale.
///
/// L'avviso non concede nulla: le capability restano quelle che la discovery
/// dichiarerà. Prima di `hubHello` non può partire, perché un'esecuzione viene
/// riportata all'hub soltanto dalla prima discovery, che segue l'handshake.
fn produced(outcome: &SignalOutcome) -> Vec<AdapterMessage> {
    let mut messages: Vec<AdapterMessage> = outcome
        .events
        .iter()
        .map(|event| AdapterMessage::SessionEvent(event.clone()))
        .collect();
    if outcome.hint
        && let Some(session_id) = &outcome.session_id
    {
        messages.push(AdapterMessage::DiscoveryHint(discovery_hint(session_id)));
    }
    messages
}

/// L'avviso di discovery per la sessione di un'esecuzione appena divenuta
/// pronta (M5.1): nomina il suo identificativo Totum, lo stesso del
/// `discoveryResult`, e nessun altro. Una sessione per avviso, quindi il
/// limite del contratto sugli identificativi (`MAX_HINTED_SESSIONS`) non si
/// può superare.
fn discovery_hint(session_id: &SessionId) -> DiscoveryHint {
    DiscoveryHint {
        session_ids: vec![session_id.clone()],
    }
}

/// L'identificativo che l'avviso di una richiesta trattenuta deve nominare
/// (M7-C1): quello Totum della sessione se la tabella la conosce, altrimenti
/// quello del runtime, che il contratto dichiara informativo e che l'hub non
/// verifica. `None` se non è un identificativo valido.
fn hint_id(known: Option<&SessionId>, runtime_session_id: &str) -> Option<SessionId> {
    match known {
        Some(session_id) => Some(session_id.clone()),
        None => SessionId::new(runtime_session_id).ok(),
    }
}

/// La superficie C su stdout: una cornice per messaggio, con identificatori
/// univoci per processo.
struct Peer {
    out: StdoutLock<'static>,
    next: u64,
}

impl Peer {
    fn new() -> Self {
        Self {
            out: io::stdout().lock(),
            next: 0,
        }
    }

    fn send(&mut self, body: AdapterMessage) -> Result<(), Exit> {
        self.next += 1;
        let id = MessageId::new(format!("cc-{}-{}", process::id(), self.next))
            .map_err(|_| Exit::internal("id di messaggio"))?;
        let message = Message {
            envelope: Envelope::new(
                ApiSurface::Adapter,
                ADAPTER_SURFACE_VERSION,
                id,
                body.message_type(),
            ),
            body: Body::Adapter(body),
        };
        let document = totum_contract::encode(&message)
            .map_err(|_| Exit::internal("messaggio non codificabile"))?;
        write_frame(&mut self.out, document.as_bytes())
            .map_err(|_| Exit::fatal("scrittura sulla superficie C fallita"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use totum_contract::envelope::MessageType;
    use totum_contract::ids::DiscoveryId;
    use totum_contract::surface_c::SessionState;

    use crate::ids;
    use crate::sessions::{DiscoveredExecution, DiscoveryOutcome, ProjectInfo, SessionTable};
    use crate::state::SignalEffect;

    const S1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";
    const S2: &str = "5d1e8f3a-2b4c-4d6e-8f0a-3c5e7a9b1d02";
    const STARTED: u64 = 1_796_398_588_002;
    const VERSION: &str = "2.1.332";

    /// Una voce di `claude agents --json` sotto la radice osservata.
    fn listed(cc: &str, pid: u32) -> DiscoveredExecution {
        DiscoveredExecution {
            cc_session_id: cc.to_owned(),
            pid,
            started_at: STARTED,
            cwd: Path::new("/t/root").to_path_buf(),
            background: false,
            project: ProjectInfo::of(Path::new("/t/root")).expect("progetto"),
            status_state: SessionState::Working,
        }
    }

    /// Una discovery che elenca le esecuzioni date.
    fn discover(table: &mut SessionTable, executions: Vec<DiscoveredExecution>) {
        table.discovery_result(
            DiscoveryId::new("d").expect("id"),
            DiscoveryOutcome::Listed(executions),
            VERSION,
        );
    }

    /// Un messaggio dell'adapter sul filo, come lo scrive [`Peer::send`].
    fn document(message_type: MessageType, body: AdapterMessage) -> String {
        totum_contract::encode(&Message {
            envelope: Envelope::new(
                ApiSurface::Adapter,
                ADAPTER_SURFACE_VERSION,
                MessageId::new("cc-1-1").expect("id di messaggio"),
                message_type,
            ),
            body: Body::Adapter(body),
        })
        .expect("messaggio valido per il contratto")
    }

    #[test]
    fn the_hint_names_one_session_and_follows_the_contract() {
        let session = SessionId::new("cc:0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01:4242:1796398588002")
            .expect("sessione");
        // Una sessione per avviso: quella dell'esecuzione, e nessun'altra.
        let hint = discovery_hint(&session);
        assert_eq!(hint.session_ids, vec![session]);
        // La codifica applica le regole del contratto; la decodifica restituisce
        // lo stesso avviso, come `discoveryHint` e senza `correlationId`.
        let encoded = document(
            MessageType::DiscoveryHint,
            AdapterMessage::DiscoveryHint(hint.clone()),
        );
        let Message {
            envelope,
            body: Body::Adapter(AdapterMessage::DiscoveryHint(decoded)),
        } = totum_contract::decode(encoded.as_bytes()).expect("avviso decodificabile")
        else {
            panic!("l'avviso non torna decodificato come `discoveryHint`");
        };
        assert_eq!(decoded, hint);
        assert_eq!(envelope.message_type, MessageType::DiscoveryHint);
        assert!(envelope.correlation_id.is_none());
    }

    #[test]
    fn the_hint_follows_the_events_of_the_same_signal() {
        let mut table = SessionTable::new().expect("tabella");
        let one = ids::session_id(S1, 1, STARTED).expect("sessione");
        let two = ids::session_id(S2, 2, STARTED).expect("sessione");
        // Due esecuzioni riportate all'hub senza le capability delle
        // approvazioni; soltanto la prima è collegata.
        discover(&mut table, vec![listed(S1, 1), listed(S2, 2)]);
        table.attach(&one);
        // Il primo segnale della collegata cambia lo stato: prima l'evento,
        // poi l'avviso.
        let outcome = table.apply_signal(S1, 1, SignalEffect::State(SessionState::Approval));
        let messages = produced(&outcome);
        assert_eq!(messages.len(), 2);
        assert!(matches!(
            &messages[0],
            AdapterMessage::SessionEvent(event) if event.session_id == one && event.revision == 1
        ));
        assert!(matches!(
            &messages[1],
            AdapterMessage::DiscoveryHint(hint) if hint.session_ids == vec![one.clone()]
        ));
        // Un segnale successivo non riavvisa: restano i soli eventi.
        let outcome = table.apply_signal(S1, 1, SignalEffect::State(SessionState::Completed));
        let messages = produced(&outcome);
        assert!(matches!(
            &messages[..],
            [AdapterMessage::SessionEvent(event)] if event.revision == 2
        ));
        // L'avviso non richiede il collegamento: senza eventi, da solo.
        let outcome = table.apply_signal(S2, 2, SignalEffect::None);
        let messages = produced(&outcome);
        assert!(matches!(
            &messages[..],
            [AdapterMessage::DiscoveryHint(hint)] if hint.session_ids == vec![two]
        ));
        // Un segnale senza eventi né avviso non produce nulla.
        let outcome = table.apply_signal(S2, 2, SignalEffect::None);
        assert!(produced(&outcome).is_empty());
    }
}
