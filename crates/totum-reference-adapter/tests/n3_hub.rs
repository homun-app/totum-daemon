//! Prove di accettazione di N3 (AD-059): l'avvio di una sessione nell'hub in
//! libreria, con l'adapter di riferimento in modalità `start`.
//!
//! Ogni prova apre un hub su un journal reale, avvia il processo
//! `totum-reference-adapter` in modalità `start` e registra i progetti
//! consentiti come li legge il residente: cartelle vere, risolte dal file
//! system dall'amministrazione locale di N2. L'adapter riconosce il progetto
//! dall'ultima cartella di `cwd` — una cartella chiamata `proj.alpha` riesce,
//! `proj.refuse` rifiuta, `proj.fail` conclude `failed`, `proj.stray` dichiara
//! un altro progetto, `proj.slow` non conclude mai, `proj.uncertain` conclude
//! con esito incerto e `proj.crash` esce dopo l'accettazione — e scrive ogni
//! `sessionStart` ricevuto in un registro della prova, così il `cwd` si
//! confronta con quello dell'elenco senza che l'hub lo conservi.
//!
//! Le prove sono scritte prima dell'implementazione e non si toccano; una
//! prova che sembra sbagliata si segnala nella PR. Specifica:
//! `docs/new-session.md`, sezione «Le prove di ciascuno».
//!
//! La radice di stato è una sottochiave che la piattaforma crea con 0700, così
//! la prova non dipende dall'umask del processo; i percorsi si costruiscono
//! con il file system della piattaforma corrente e si risolvono con
//! `resolve_directory`, mai come testo.

#[path = "support/harness.rs"]
mod harness;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use totum_contract::envelope::{ApiSurface, Envelope, MessageType};
use totum_contract::error::ErrorCode;
use totum_contract::ids::{
    CommandId, CorrelationId, MessageId, ProductId, SessionId, TechnicalSurfaceId,
};
use totum_contract::limits::MAX_MESSAGE_BYTES;
use totum_contract::message::{Body, ControllerMessage, Message};
use totum_contract::surface_b::{
    CommandBody, CommandLookupOutcome, CommandReceipt, CommandState, CommandSubmit,
    ControllerAction, RequestState, RiskClass, StartSession,
};
use totum_contract::surface_c::{
    OperationOutcome, SessionMode, SessionState, UnknownOutcomeReason,
};
use totum_contract::{ADMIN_SURFACE_VERSION, decode};
use totum_daemon::administration::{Project, Projects, resolve_directory};
use totum_daemon::authz::{AuthzError, SuspensionReason};
use totum_daemon::command_dispatch::{DOMAIN as COMMANDS_DOMAIN, DispatchError};
use totum_daemon::controller_registry::ControllerGrants;
use totum_daemon::diagnostics::events::{Event, SessionStart as SessionStartLog};
use totum_daemon::event_normalizer::{self, Decoded as RegistryDecoded};
use totum_daemon::hub::{Hub, HubAdapter, HubError, HubOptions};
use totum_daemon::journal::Journal;
use totum_daemon::platform;
use totum_daemon::registry::{Registry, RegistryEvent};
use totum_daemon::streaming::Destination;

const ADAPTER: &str = "reference";
const SECOND: &str = "reference-two";
const INSTANCE: &str = "ref.adapter";
const CONTROLLER: &str = "controller-1";
const OTHER: &str = "controller-2";
const PRODUCT: &str = "reference";
const PROMPT: &str = "Spiega cosa cambia in questa branch.";
const PATIENCE: Duration = Duration::from_secs(20);
const SLICE: Duration = Duration::from_millis(50);

// --- attrezzatura -----------------------------------------------------------

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/n3-hub-tests");
        std::fs::create_dir_all(&base).expect("directory di prova");
        let path = base.join(format!(
            "{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("radice di prova");
        Self { path }
    }

    /// Il registro in cui l'adapter scrive ogni `sessionStart` ricevuto.
    fn start_log(&self) -> PathBuf {
        self.path.join("start-log.jsonl")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn skip_if_elevated() -> bool {
    let elevated = platform::is_elevated().expect("rilevamento dell'elevazione");
    if elevated {
        eprintln!("prova saltata: esecuzione elevata, la radice di stato verrebbe rifiutata");
    }
    elevated
}

/// Journal della radice di prova, con il lock che vive quanto l'hub: preso
/// sotto la guardia dell'harness, così un figlio nato da un'altra prova mentre
/// questo thread lo teneva non può trattenerlo oltre la riapertura.
fn open_journal(scratch: &Scratch) -> Journal {
    harness::open_journal(&scratch.path.join("state"))
}

/// Una cartella di progetto esistente sotto la radice di prova, risolta
/// dall'amministrazione locale di N2 in una voce dell'elenco: percorso
/// canonico ed identificativo.
fn labelled(scratch: &Scratch, name: &str, label: &str) -> Project {
    let path = scratch.path.join(name);
    std::fs::create_dir(&path).expect("cartella di prova");
    resolve_directory(path.to_str().expect("percorso UTF-8"), Some(label))
        .expect("progetto risolto")
}

fn project(scratch: &Scratch, name: &str) -> Project {
    labelled(scratch, name, name)
}

/// L'elenco dei progetti come lo legge il residente da `projects.json`.
fn listing(projects: &[Project]) -> Projects {
    let mut listed = Projects::empty();
    for project in projects {
        listed.add(project.clone()).expect("progetto nell'elenco");
    }
    listed
}

fn host(mode: &str, start_log: Option<&Path>) -> totum_daemon::adapter_host::HostConfig {
    let mut host = totum_daemon::adapter_host::HostConfig::new(
        PathBuf::from(env!("CARGO_BIN_EXE_totum-reference-adapter")),
        ProductId::new(PRODUCT).expect("prodotto sintetico"),
        TechnicalSurfaceId::new("synthetic").expect("superficie sintetica"),
    )
    .expect("configurazione dell'host");
    host.arguments.push(mode.into());
    if let Some(log) = start_log {
        host.arguments.push(log.as_os_str().to_owned());
    }
    host.quarantine = false;
    host
}

fn options(projects: &[Project]) -> HubOptions {
    HubOptions {
        projects: listing(projects),
        ..HubOptions::default()
    }
}

/// Hub con l'adapter di riferimento in modalità `start`: tre sessioni
/// collegate, quelle di `normal`, e il registro degli avvii della prova.
fn started_hub(scratch: &Scratch, projects: &[Project]) -> Hub {
    let mut hub = Hub::open(
        open_journal(scratch),
        vec![HubAdapter {
            name: ADAPTER.to_owned(),
            host: host("start", Some(&scratch.start_log())),
        }],
        options(projects),
    )
    .expect("hub aperto");
    // Il processo dell'adapter nasce qui, dentro la libreria: come ogni
    // avvio di un figlio, la chiamata passa dalla guardia dell'harness.
    assert_eq!(
        harness::spawning(|| hub.start_adapter(ADAPTER)).expect("adapter avviato"),
        3,
        "la discovery è quella di `normal`"
    );
    hub
}

/// Hub riaperto su un journal già scritto, senza alcun adapter configurato.
fn reopened(scratch: &Scratch, projects: &[Project]) -> Hub {
    Hub::open(open_journal(scratch), Vec::new(), options(projects)).expect("hub riaperto")
}

fn register(
    hub: &mut Hub,
    id: &str,
    max_class: RiskClass,
    destinations: impl IntoIterator<Item = Destination>,
    action: bool,
) {
    let mut grants = ControllerGrants::with_destinations(max_class, destinations);
    if action {
        grants.actions.insert(ControllerAction::StartSession);
    }
    hub.register_controller(id, grants)
        .expect("controller registrato");
}

/// Un controller con `hub`, classe `high` e l'azione `startSession`.
fn phone(hub: &mut Hub, id: &str) {
    register(hub, id, RiskClass::High, [Destination::hub()], true);
}

fn record(hub: &Hub, provider: &str) -> Option<totum_daemon::registry::SessionRecord> {
    hub.session_for_provider(INSTANCE, provider).cloned()
}

fn command(value: &str) -> CommandId {
    value.parse().expect("comando")
}

fn project_id(project: &Project) -> totum_contract::ProjectId {
    project.project_id.parse().expect("progetto")
}

fn start(command_id: &str, project: &Project, prompt: &str, confirmed: bool) -> StartSession {
    StartSession {
        command_id: command(command_id),
        product_id: ProductId::new(PRODUCT).expect("prodotto sintetico"),
        project_id: project_id(project),
        prompt: prompt.to_owned(),
        confirmed,
        expires_at_unix_ms: None,
    }
}

fn state(hub: &Hub, command_id: &str) -> Option<CommandState> {
    match hub.lookup(&command(command_id)).result {
        CommandLookupOutcome::Found { receipt } => Some(receipt.state),
        CommandLookupOutcome::NotFound => None,
    }
}

fn found(hub: &Hub, command_id: &str) -> CommandReceipt {
    match hub.lookup(&command(command_id)).result {
        CommandLookupOutcome::Found { receipt } => receipt,
        CommandLookupOutcome::NotFound => panic!("command {command_id} must be registered"),
    }
}

fn not_registered(hub: &Hub, command_id: &str) {
    assert!(
        matches!(
            hub.lookup(&command(command_id)).result,
            CommandLookupOutcome::NotFound
        ),
        "command {command_id} must not be registered"
    );
}

fn refusal(receipt: &CommandReceipt, code: ErrorCode, detail: &str, retryable: bool) {
    assert_eq!(receipt.state, CommandState::Rejected, "{receipt:?}");
    assert!(receipt.outcome.is_none() && receipt.session_id.is_none());
    let error = receipt.error.as_ref().expect("motivo del rifiuto");
    assert_eq!(error.code, code, "{receipt:?}");
    assert_eq!(error.detail.as_deref(), Some(detail), "{receipt:?}");
    assert_eq!(error.retryable, retryable, "{receipt:?}");
}

/// Un rifiuto dell'autorizzazione è `Denied`: la ricevuta la compone chi
/// serve il controller, e l'hub non registra nulla.
fn denied(result: Result<CommandReceipt, HubError>, expected: AuthzError) -> AuthzError {
    match result {
        Err(HubError::Denied(error)) => {
            assert_eq!(error, expected, "{error}");
            error
        }
        other => panic!("atteso Denied({expected:?}), trovato {other:?}"),
    }
}

fn request_state(hub: &Hub, session: &SessionId, request: &str) -> Option<RequestState> {
    hub.request(session, &request.parse().expect("richiesta"))
        .map(|record| record.state())
}

fn pump_until(hub: &mut Hub, what: &str, mut done: impl FnMut(&Hub) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done(hub) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        hub.pump(SLICE)
            .unwrap_or_else(|error| panic!("pump must stay Ok while {what}: {error:?}"));
    }
}

/// Documenti della superficie B nello snapshot del controller.
fn snapshot_documents(hub: &mut Hub) -> Vec<Value> {
    hub.snapshot(CONTROLLER)
        .expect("snapshot")
        .events
        .iter()
        .map(|event| {
            let message = decode(event.payload.as_bytes())
                .unwrap_or_else(|error| panic!("payload must decode: {error}"));
            assert!(matches!(message.body, Body::Controller(_)));
            serde_json::from_str(&event.payload).expect("payload JSON")
        })
        .collect()
}

/// Ultima vista pubblicata della sessione.
fn last_view<'a>(documents: &'a [Value], session: &SessionId) -> &'a Value {
    documents
        .iter()
        .rev()
        .find(|document| {
            document["type"] == json!("sessionUpdate")
                && document["session"]["sessionId"] == json!(session.as_str())
        })
        .unwrap_or_else(|| panic!("no sessionUpdate for {session}"))
}

/// La prima vista pubblicata della sessione: quella a revisione zero, con
/// cui l'hub annuncia la sessione nata.
fn first_view<'a>(documents: &'a [Value], session: &SessionId) -> &'a Value {
    documents
        .iter()
        .find(|document| {
            document["type"] == json!("sessionUpdate")
                && document["session"]["sessionId"] == json!(session.as_str())
        })
        .unwrap_or_else(|| panic!("no sessionUpdate for {session}"))
}

/// Ultimo `requestUpdate` della richiesta visto dal controller nello snapshot.
fn seen_request(hub: &mut Hub, session: &SessionId, request: &str) -> Value {
    snapshot_documents(hub)
        .into_iter()
        .filter(|document| document["type"] == json!("requestUpdate"))
        .rev()
        .find(|document| {
            document["request"]["sessionId"] == json!(session.as_str())
                && document["request"]["requestId"] == json!(request)
        })
        .unwrap_or_else(|| panic!("request {request} must be visible to the controller"))
}

fn approve(command_id: &str, session: &SessionId, update: &Value) -> CommandSubmit {
    CommandSubmit {
        command_id: command(command_id),
        session_id: session.clone(),
        expires_at_unix_ms: None,
        command: CommandBody::Approve {
            request_id: update["request"]["requestId"]
                .as_str()
                .expect("requestId")
                .parse()
                .expect("richiesta"),
            request_revision: update["revision"].as_u64().expect("revisione"),
            action_digest: update["request"]["action"]["digest"]
                .as_str()
                .expect("impronta")
                .parse()
                .expect("impronta valida"),
            confirmed: true,
        },
    }
}

/// Il registro degli avvii dell'adapter: un documento per riga, quello che
/// l'adapter ha ricevuto, con l'envelope.
fn start_log(scratch: &Scratch) -> Vec<Value> {
    let text = std::fs::read_to_string(scratch.start_log()).unwrap_or_default();
    text.lines()
        .map(|line| serde_json::from_str(line).expect("documento del registro"))
        .collect()
}

/// Tutti i record del journal di ogni dominio, letti a pagine: il payload
/// com'è scritto.
fn payloads(journal: &Journal) -> Vec<Vec<u8>> {
    const PAGE: usize = 16;
    let mut payloads = Vec::new();
    let mut after = 0;
    loop {
        let page = journal
            .read_after(after, PAGE)
            .expect("lettura del journal");
        let full = page.len() == PAGE;
        if let Some(last) = page.last() {
            after = last.sequence;
        }
        payloads.extend(page.into_iter().map(|event| event.payload));
        if !full {
            return payloads;
        }
    }
}

/// Gli eventi del dominio `commands` di un comando, nell'ordine del journal.
fn command_events(journal: &Journal, command_id: &str) -> Vec<Value> {
    payloads(journal)
        .iter()
        .filter_map(|payload| serde_json::from_slice::<Value>(payload).ok())
        .filter(|value| {
            value["domain"] == json!(COMMANDS_DOMAIN)
                && value["event"]["commandId"] == json!(command_id)
        })
        .map(|value| value["event"].clone())
        .collect()
}

fn kinds(events: &[Value]) -> Vec<String> {
    events
        .iter()
        .map(|event| event["kind"].as_str().expect("kind").to_owned())
        .collect()
}

/// Eventi del dominio `registry` conservati nel journal.
fn registry_events(journal: &Journal) -> Vec<RegistryEvent> {
    payloads(journal)
        .into_iter()
        .filter_map(|payload| match event_normalizer::decode(&payload) {
            Ok(RegistryDecoded::Event(event)) => Some(event),
            Ok(RegistryDecoded::Foreign) => None,
            Err(error) => panic!("documento del registry non valido: {error}"),
        })
        .collect()
}

/// Il catalogo ricostruito dal journal, per le prove che lo rileggono dopo
/// la chiusura dell'hub.
fn catalog_after(journal: &Journal) -> Registry {
    let mut registry = Registry::new();
    event_normalizer::replay(journal, &mut registry).expect("replay del catalogo");
    registry
}

fn session_log(
    controller: &str,
    project: &Project,
    session: Option<&SessionId>,
) -> SessionStartLog {
    SessionStartLog {
        controller: controller.to_owned(),
        adapter: ADAPTER.to_owned(),
        project: project.project_id.clone(),
        session: session.map(|session| session.to_string()),
    }
}

// --- prove ------------------------------------------------------------------

/// Da `accepted` a `dispatched` a `succeeded`: la ricevuta finale nomina la
/// sessione nata, la vista pubblicata a revisione zero porta il progetto
/// dell'operazione e la modalità `managed`, la sessione è nel catalogo e poco
/// dopo chiede un'approvazione che lo stesso controller decide.
#[test]
fn a_start_walks_from_accepted_to_dispatched_to_succeeded_and_the_session_is_published() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let project = project(&scratch, "proj.alpha");
    let mut hub = started_hub(&scratch, std::slice::from_ref(&project));
    phone(&mut hub, CONTROLLER);
    let command_id = "cmd.start.alpha";

    let receipt = hub
        .start_session(CONTROLLER, start(command_id, &project, PROMPT, true))
        .expect("avvio");
    assert_eq!(receipt.state, CommandState::Dispatched, "{receipt:?}");
    assert!(
        receipt.session_id.is_none(),
        "`dispatched` non nomina la sessione: {receipt:?}"
    );
    assert!(receipt.outcome.is_none() && receipt.error.is_none());

    // L'adapter ha ricevuto un solo `sessionStart`, con il `cwd` dell'elenco.
    let log = start_log(&scratch);
    assert_eq!(log.len(), 1, "{log:?}");
    assert_eq!(log[0]["type"], json!("sessionStart"));
    assert_eq!(
        log[0]["operationId"],
        json!(format!("totum.op.{command_id}"))
    );
    assert_eq!(log[0]["projectId"], json!(project.project_id));
    assert_eq!(log[0]["cwd"], json!(project.path));
    assert_eq!(log[0]["prompt"], json!(PROMPT));
    assert!(log[0].get("expiresAtUnixMs").is_none());

    pump_until(&mut hub, "the start result", |hub| {
        state(hub, command_id) == Some(CommandState::Succeeded)
    });
    let receipt = found(&hub, command_id);
    assert_eq!(receipt.state, CommandState::Succeeded, "{receipt:?}");
    assert_eq!(
        receipt.outcome,
        Some(OperationOutcome::Succeeded { summary: None })
    );
    assert_eq!(receipt.error, None);
    let session = receipt
        .session_id
        .expect("la sessione nata è nominata dalla ricevuta finale");

    // La sessione è nel catalogo con l'identificativo di progetto
    // dell'operazione e in modalità `managed`. Stato e revisione non si
    // fissano qui: al collegamento la sessione chiede subito un'approvazione
    // e lo stesso giro di lettura può averla già applicata.
    let born = record(&hub, "sess.started.1").expect("la sessione nata nel catalogo");
    assert_eq!(born.id.as_str(), session.as_str());
    assert_eq!(born.project_id, project.project_id);
    assert_eq!(born.mode, SessionMode::Managed);
    assert_eq!(born.runtime_id, "rt.alpha");

    // La prima vista della sessione è pubblicata a revisione zero, com'è
    // nata, con il progetto e il modo dell'operazione.
    let documents = snapshot_documents(&mut hub);
    let view = first_view(&documents, &session);
    assert_eq!(view["session"]["projectId"], json!(project.project_id));
    assert_eq!(view["session"]["mode"], json!("managed"));
    assert_eq!(view["session"]["revision"], json!(0));
    assert_eq!(view["session"]["state"], json!("working"));
    assert_eq!(view["session"]["productId"], json!(PRODUCT));
    assert!(
        !view.to_string().contains(&project.path),
        "il percorso non sale mai verso il controller: {view}"
    );

    // Poco dopo la sessione chiede un'approvazione, che lo stesso controller
    // decide: da qui in avanti vive come ogni altra.
    pump_until(&mut hub, "the approval request", |hub| {
        request_state(hub, &session, "req.started.1").is_some()
    });
    let seen = seen_request(&mut hub, &session, "req.started.1");
    assert_eq!(seen["state"], json!("pending"));
    let decided = hub
        .submit(CONTROLLER, approve("cmd.start.approve", &session, &seen))
        .expect("decisione");
    assert_eq!(decided.state, CommandState::Succeeded, "{decided:?}");
    pump_until(&mut hub, "the applied decision", |hub| {
        request_state(hub, &session, "req.started.1") == Some(RequestState::Applied)
    });

    // Il log riceve un solo evento dell'avvio, con gli identificativi.
    assert_eq!(
        hub.take_log_events(),
        [Event::SessionStarted(session_log(
            CONTROLLER,
            &project,
            Some(&session)
        ))]
    );

    // La discovery successiva ridichiara la sessione nata con il suo progetto:
    // l'adapter resta pronto, la sessione resta nel catalogo e nulla si
    // journala, come per una discovery identica.
    assert_eq!(hub.rediscover(ADAPTER).expect("discovery"), 0);
    assert_eq!(
        hub.adapter_state(ADAPTER),
        Some(totum_daemon::adapter_host::HostState::Ready)
    );
    let after = record(&hub, "sess.started.1").expect("la sessione resta nel catalogo");
    assert_eq!(after.project_id, project.project_id);
    assert_eq!(after.state, SessionState::Approval);

    // Nel journal: `accepted`, `dispatched` e `startResolved`, la dichiarazione
    // della sessione nel dominio del catalogo e una sola discovery, quella
    // dell'avvio: la discovery successiva non ha scritto nulla.
    let journal = hub.close().expect("hub chiuso");
    assert_eq!(
        kinds(&command_events(&journal, command_id)),
        ["accepted", "dispatched", "startResolved"],
        "da accepted a dispatched a succeeded"
    );
    let events = registry_events(&journal);
    assert!(
        events.iter().any(|event| matches!(
            event,
            RegistryEvent::SessionDeclared { session, .. } if session.session_id == "sess.started.1"
        )),
        "la sessione nata è dichiarata nel catalogo"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, RegistryEvent::Discovery { .. }))
            .count(),
        1,
        "la discovery che ridichiara la sessione nata non si journala: {events:?}"
    );
}

/// Senza conferma esplicita l'avvio è respinto in modo riprovabile e nulla si
/// journala; lo stesso comando con la conferma passa.
#[test]
fn a_start_without_confirmation_is_refused_and_nothing_is_journaled() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let project = project(&scratch, "proj.alpha");
    let mut hub = started_hub(&scratch, std::slice::from_ref(&project));
    phone(&mut hub, CONTROLLER);
    let command_id = "cmd.unconfirmed";

    denied(
        hub.start_session(CONTROLLER, start(command_id, &project, PROMPT, false)),
        AuthzError::ConfirmationRequired,
    );
    not_registered(&hub, command_id);
    assert!(
        start_log(&scratch).is_empty(),
        "nessuna operazione raggiunge l'adapter senza conferma"
    );

    // Lo stesso comando, confermato, passa.
    let receipt = hub
        .start_session(CONTROLLER, start(command_id, &project, PROMPT, true))
        .expect("avvio confermato");
    assert_eq!(receipt.state, CommandState::Dispatched);
    let journal = hub.close().expect("hub chiuso");
    assert_eq!(
        kinds(&command_events(&journal, command_id)),
        ["accepted", "dispatched"],
        "il rifiuto per conferma mancante non si journala"
    );
}

/// Azione, progetto e classe non concessi: la copertura del progetto precede
/// ogni informazione su di esso, quindi un progetto sconosciuto e uno non
/// concesso hanno la stessa ricevuta per chi non ha `hub`.
#[test]
fn action_project_and_class_refusals_share_one_receipt_for_unknown_and_ungranted_projects() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let alpha = project(&scratch, "proj.alpha");
    let beta = project(&scratch, "proj.beta");
    let mut hub = started_hub(&scratch, &[alpha.clone(), beta.clone()]);

    // Senza l'azione: `actionNotGranted`, qualunque sia il progetto.
    register(
        &mut hub,
        "no-action",
        RiskClass::High,
        [Destination::hub()],
        false,
    );
    denied(
        hub.start_session("no-action", start("cmd.no-action", &alpha, PROMPT, true)),
        AuthzError::ActionNotGranted,
    );
    not_registered(&hub, "cmd.no-action");

    // Con l'azione ma classe massima sotto `high`: `classAboveGrant`.
    register(
        &mut hub,
        "medium",
        RiskClass::Medium,
        [Destination::hub()],
        true,
    );
    denied(
        hub.start_session("medium", start("cmd.medium", &alpha, PROMPT, true)),
        AuthzError::ClassAboveGrant {
            risk: RiskClass::High,
            granted: RiskClass::Medium,
        },
    );
    not_registered(&hub, "cmd.medium");

    // Con l'azione e `high`, ma soltanto `project:<alpha>`: un progetto
    // dell'elenco non concesso e uno sconosciuto hanno la stessa ricevuta.
    register(
        &mut hub,
        "scoped",
        RiskClass::High,
        [Destination::Project(project_id(&alpha))],
        true,
    );
    let ungranted = denied(
        hub.start_session("scoped", start("cmd.scoped.beta", &beta, PROMPT, true)),
        AuthzError::ProjectNotGranted,
    );
    not_registered(&hub, "cmd.scoped.beta");
    let mut stranger = start("cmd.scoped.unknown", &alpha, PROMPT, true);
    stranger.project_id = "prj.0000000000000000".parse().expect("identificativo");
    let unknown = denied(
        hub.start_session("scoped", stranger),
        AuthzError::ProjectNotGranted,
    );
    not_registered(&hub, "cmd.scoped.unknown");
    assert_eq!(
        ungranted, unknown,
        "lo stesso rifiuto per un progetto non concesso e per uno sconosciuto"
    );
    assert!(
        start_log(&scratch).is_empty(),
        "nessun rifiuto raggiunge l'adapter"
    );

    // Il progetto concesso passa.
    let receipt = hub
        .start_session("scoped", start("cmd.scoped.alpha", &alpha, PROMPT, true))
        .expect("avvio");
    assert_eq!(receipt.state, CommandState::Dispatched);

    // Nulla dei rifiuti è nel journal.
    let journal = hub.close().expect("hub chiuso");
    for refused in [
        "cmd.no-action",
        "cmd.medium",
        "cmd.scoped.beta",
        "cmd.scoped.unknown",
    ] {
        assert!(
            command_events(&journal, refused).is_empty(),
            "{refused} non si journala"
        );
    }
}

/// Progetto fuori dall'elenco, prodotto che nessun adapter pronto serve e
/// runtime senza `startTask`: ricevute non registrate, e nessuna operazione
/// raggiunge l'adapter. Due adapter pronti per lo stesso prodotto sono un
/// payload non valido.
#[test]
fn payload_target_and_capability_refusals_are_not_registered() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let listed = project(&scratch, "proj.alpha");
    let outside = project(&scratch, "outside");
    let mut hub = started_hub(&scratch, std::slice::from_ref(&listed));
    phone(&mut hub, CONTROLLER);

    // Prodotto che nessun adapter pronto dichiara: `targetUnavailable`.
    let mut stranger = start("cmd.product", &listed, PROMPT, true);
    stranger.product_id = ProductId::new("gemini-cli").expect("prodotto");
    let receipt = hub.start_session(CONTROLLER, stranger).expect("rifiuto");
    refusal(
        &receipt,
        ErrorCode::TargetUnavailable,
        "productUnavailable",
        true,
    );
    not_registered(&hub, "cmd.product");

    // Progetto fuori dall'elenco: `invalidPayload`.
    let receipt = hub
        .start_session(CONTROLLER, start("cmd.outside", &outside, PROMPT, true))
        .expect("rifiuto");
    refusal(
        &receipt,
        ErrorCode::InvalidPayload,
        "projectNotListed",
        false,
    );
    not_registered(&hub, "cmd.outside");
    assert!(
        start_log(&scratch).is_empty(),
        "nessun rifiuto raggiunge l'adapter"
    );
    let journal = hub.close().expect("hub chiuso");
    assert!(command_events(&journal, "cmd.outside").is_empty());
    assert!(command_events(&journal, "cmd.product").is_empty());

    // Runtime senza `startTask`: `unsupportedCapability`.
    let scratch = Scratch::new();
    let listed = project(&scratch, "proj.alpha");
    let mut hub = Hub::open(
        open_journal(&scratch),
        vec![HubAdapter {
            name: ADAPTER.to_owned(),
            host: host("normal", None),
        }],
        options(std::slice::from_ref(&listed)),
    )
    .expect("hub aperto");
    assert_eq!(
        harness::spawning(|| hub.start_adapter(ADAPTER)).expect("adapter avviato"),
        3
    );
    phone(&mut hub, CONTROLLER);
    let receipt = hub
        .start_session(
            CONTROLLER,
            start("cmd.no-start-task", &listed, PROMPT, true),
        )
        .expect("rifiuto");
    refusal(
        &receipt,
        ErrorCode::UnsupportedCapability,
        "startTaskUnavailable",
        true,
    );
    not_registered(&hub, "cmd.no-start-task");
    hub.close().expect("hub chiuso");

    // Due adapter pronti servono lo stesso prodotto: `invalidPayload`.
    let scratch = Scratch::new();
    let listed = project(&scratch, "proj.alpha");
    let mut hub = Hub::open(
        open_journal(&scratch),
        vec![
            HubAdapter {
                name: ADAPTER.to_owned(),
                host: host("start", Some(&scratch.start_log())),
            },
            HubAdapter {
                name: SECOND.to_owned(),
                host: host("start", Some(&scratch.start_log())),
            },
        ],
        options(std::slice::from_ref(&listed)),
    )
    .expect("hub aperto");
    assert_eq!(
        harness::spawning(|| hub.start_adapter(ADAPTER)).expect("primo adapter"),
        3
    );
    assert_eq!(
        harness::spawning(|| hub.start_adapter(SECOND)).expect("secondo adapter"),
        3
    );
    phone(&mut hub, CONTROLLER);
    let receipt = hub
        .start_session(CONTROLLER, start("cmd.ambiguous", &listed, PROMPT, true))
        .expect("rifiuto");
    refusal(
        &receipt,
        ErrorCode::InvalidPayload,
        "productAmbiguous",
        false,
    );
    not_registered(&hub, "cmd.ambiguous");
    assert!(
        start_log(&scratch).is_empty(),
        "nessuna operazione raggiunge un adapter quando il prodotto è ambiguo"
    );
    hub.close().expect("hub chiuso");
}

/// Un controller ha al più un avvio in corso: il secondo, prima che il primo
/// sia concluso, riceve `rateLimited`, riprovabile e non registrato; un altro
/// controller non è limitato.
#[test]
fn a_second_start_while_one_is_in_course_is_rate_limited() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let slow = project(&scratch, "proj.slow");
    let mut hub = started_hub(&scratch, std::slice::from_ref(&slow));
    phone(&mut hub, CONTROLLER);
    phone(&mut hub, OTHER);

    let first = hub
        .start_session(CONTROLLER, start("cmd.slow.1", &slow, PROMPT, true))
        .expect("primo avvio");
    assert_eq!(first.state, CommandState::Dispatched);
    let second = hub
        .start_session(CONTROLLER, start("cmd.slow.2", &slow, PROMPT, true))
        .expect("rifiuto");
    refusal(&second, ErrorCode::RateLimited, "startInProgress", true);
    not_registered(&hub, "cmd.slow.2");

    // Un altro controller non è limitato.
    let other = hub
        .start_session(OTHER, start("cmd.slow.other", &slow, PROMPT, true))
        .expect("avvio di un altro controller");
    assert_eq!(other.state, CommandState::Dispatched);
    assert_eq!(
        start_log(&scratch).len(),
        2,
        "una sola operazione per ciascuno"
    );

    // Il primo resta in corso e la sua ricevuta non cambia.
    assert_eq!(found(&hub, "cmd.slow.1"), first);
    hub.close().expect("hub chiuso");
}

/// Lo stesso `commandId` con lo stesso payload restituisce la ricevuta
/// corrente senza una seconda operazione; un payload diverso, un altro
/// controller o un identificativo già usato da un `commandSubmit` sono un
/// conflitto.
#[test]
fn the_same_start_is_idempotent_and_a_different_payload_or_controller_conflicts() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let slow = project(&scratch, "proj.slow");
    let mut hub = started_hub(&scratch, std::slice::from_ref(&slow));
    phone(&mut hub, CONTROLLER);
    phone(&mut hub, OTHER);

    let first = hub
        .start_session(CONTROLLER, start("cmd.idem", &slow, "primo prompt", true))
        .expect("avvio");
    let again = hub
        .start_session(CONTROLLER, start("cmd.idem", &slow, "primo prompt", true))
        .expect("ripetizione");
    assert_eq!(
        again, first,
        "la ricevuta corrente, senza una seconda operazione"
    );
    assert_eq!(start_log(&scratch).len(), 1);
    assert_eq!(state(&hub, "cmd.idem"), Some(CommandState::Dispatched));

    // Un payload diverso: conflitto.
    assert!(matches!(
        hub.start_session(CONTROLLER, start("cmd.idem", &slow, "altro prompt", true)),
        Err(HubError::Dispatch(DispatchError::IdempotencyConflict))
    ));
    // Un altro controller: conflitto, mai la ricevuta altrui.
    assert!(matches!(
        hub.start_session(OTHER, start("cmd.idem", &slow, "primo prompt", true)),
        Err(HubError::Dispatch(DispatchError::IdempotencyConflict))
    ));
    assert_eq!(start_log(&scratch).len(), 1);
    assert!(
        matches!(
            hub.lookup_for(OTHER, &command("cmd.idem")).result,
            CommandLookupOutcome::NotFound
        ),
        "la ricevuta appartiene a chi ha registrato il comando"
    );

    // Lo stesso identificativo per una decisione: conflitto, perché gli avvii
    // condividono con i comandi lo spazio degli identificatori.
    let submit = CommandSubmit {
        command_id: command("cmd.idem"),
        session_id: "totum.session.1".parse().expect("sessione"),
        expires_at_unix_ms: None,
        command: CommandBody::Stop,
    };
    assert!(matches!(
        hub.submit(CONTROLLER, submit),
        Err(HubError::Dispatch(DispatchError::IdempotencyConflict))
    ));
    hub.close().expect("hub chiuso");

    // E viceversa: un comando registrato prima, letto dal journal, occupa
    // l'identificativo per un avvio.
    let scratch = Scratch::new();
    let listed = project(&scratch, "proj.alpha");
    let mut journal = open_journal(&scratch);
    let shared = format!(
        r#"{{"domain":"commands","schemaVersion":1,"event":{{"kind":"accepted","commandId":"cmd.shared","submission":{{"sessionId":"totum.session.1","command":{{"kind":"approve","requestId":"req.one","requestRevision":1,"actionDigest":"0123456789abcdef0123456789abcdef","confirmed":true}},"controllerId":"{CONTROLLER}"}}}}}}"#
    );
    journal
        .append(&[shared.as_bytes()])
        .expect("comando nel journal");
    drop(journal);
    let mut hub = reopened(&scratch, std::slice::from_ref(&listed));
    phone(&mut hub, CONTROLLER);
    assert!(matches!(
        hub.start_session(CONTROLLER, start("cmd.shared", &listed, PROMPT, true)),
        Err(HubError::Dispatch(DispatchError::IdempotencyConflict))
    ));
    hub.close().expect("hub chiuso");
}

/// Il rifiuto dell'adapter è registrato con il suo errore; `failed` e
/// `outcomeUnknown` chiudono il comando senza sessione e lasciano nel log un
/// evento di livello `warn`.
#[test]
fn the_adapter_refusal_failure_and_uncertain_outcome_close_the_command() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let refuse = project(&scratch, "proj.refuse");
    let fail = project(&scratch, "proj.fail");
    let uncertain = project(&scratch, "proj.uncertain");
    let mut hub = started_hub(&scratch, &[refuse.clone(), fail.clone(), uncertain.clone()]);
    phone(&mut hub, CONTROLLER);

    // Rifiuto immediato: `rejected` con l'errore dell'adapter, registrato.
    let receipt = hub
        .start_session(CONTROLLER, start("cmd.refuse", &refuse, PROMPT, true))
        .expect("rifiuto dell'adapter");
    assert_eq!(receipt.state, CommandState::Rejected, "{receipt:?}");
    let error = receipt.error.as_ref().expect("errore dell'adapter");
    assert_eq!(error.code, ErrorCode::InvalidPayload);
    assert!(receipt.outcome.is_none() && receipt.session_id.is_none());
    assert_eq!(
        found(&hub, "cmd.refuse"),
        receipt,
        "il rifiuto dell'adapter si registra"
    );

    // `failed`: concluso senza sessione.
    let receipt = hub
        .start_session(CONTROLLER, start("cmd.fail", &fail, PROMPT, true))
        .expect("avvio");
    assert_eq!(receipt.state, CommandState::Dispatched);
    pump_until(&mut hub, "the failed result", |hub| {
        state(hub, "cmd.fail") == Some(CommandState::Failed)
    });
    let failed = found(&hub, "cmd.fail");
    assert_eq!(failed.state, CommandState::Failed, "{failed:?}");
    assert!(matches!(
        failed.outcome,
        Some(OperationOutcome::Failed { .. })
    ));
    assert!(failed.session_id.is_none(), "{failed:?}");

    // `outcomeUnknown` dichiarato dall'adapter: concluso senza sessione.
    let receipt = hub
        .start_session(CONTROLLER, start("cmd.uncertain", &uncertain, PROMPT, true))
        .expect("avvio");
    assert_eq!(receipt.state, CommandState::Dispatched);
    pump_until(&mut hub, "the uncertain result", |hub| {
        state(hub, "cmd.uncertain") == Some(CommandState::OutcomeUnknown)
    });
    let unknown = found(&hub, "cmd.uncertain");
    assert_eq!(unknown.state, CommandState::OutcomeUnknown, "{unknown:?}");
    assert_eq!(
        unknown.outcome,
        Some(OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::RuntimeUnobservable
        })
    );
    assert!(unknown.session_id.is_none(), "{unknown:?}");
    assert_eq!(
        start_log(&scratch).len(),
        3,
        "una operazione per ciascuno, il rifiutato compreso"
    );

    // Il log riceve un evento per esito, ciascuno con gli identificativi.
    let mut events = hub.take_log_events();
    events.sort_by_key(|event| event.code().to_owned());
    assert_eq!(
        events,
        [
            Event::SessionStartFailed(session_log(CONTROLLER, &fail, None)),
            Event::SessionStartUncertain(session_log(CONTROLLER, &uncertain, None)),
        ]
    );
    for event in &events {
        assert_eq!(event.level(), totum_daemon::diagnostics::Level::Warn);
    }

    let journal = hub.close().expect("hub chiuso");
    assert_eq!(
        kinds(&command_events(&journal, "cmd.refuse")),
        ["accepted", "rejected"]
    );
    assert_eq!(
        kinds(&command_events(&journal, "cmd.fail")),
        ["accepted", "dispatched", "startResolved"]
    );
    assert_eq!(
        kinds(&command_events(&journal, "cmd.uncertain")),
        ["accepted", "dispatched", "startResolved"]
    );
    assert!(
        catalog_after(&journal)
            .session_for_provider(INSTANCE, "sess.started.1")
            .is_none(),
        "nessuna sessione nasce da un esito senza sessione"
    );
}

/// Un descrittore che nomina un altro progetto è una violazione di
/// provenienza: l'adapter è sospeso, il comando si chiude come incerto con
/// `noAcknowledgement`, nessuna sessione entra nel catalogo e un avvio
/// successivo sullo stesso adapter riceve `suspended`.
#[test]
fn a_descriptor_of_another_project_suspends_the_adapter_and_closes_the_command_as_uncertain() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let stray = project(&scratch, "proj.stray");
    let alpha = project(&scratch, "proj.alpha");
    let mut hub = started_hub(&scratch, &[stray.clone(), alpha.clone()]);
    phone(&mut hub, CONTROLLER);

    let receipt = hub
        .start_session(CONTROLLER, start("cmd.stray", &stray, PROMPT, true))
        .expect("avvio");
    assert_eq!(receipt.state, CommandState::Dispatched);
    pump_until(&mut hub, "the stray result", |hub| {
        state(hub, "cmd.stray") == Some(CommandState::OutcomeUnknown)
    });
    let unknown = found(&hub, "cmd.stray");
    assert_eq!(unknown.state, CommandState::OutcomeUnknown, "{unknown:?}");
    assert_eq!(
        unknown.outcome,
        Some(OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::NoAcknowledgement
        })
    );
    assert!(unknown.session_id.is_none(), "{unknown:?}");

    // L'adapter è sospeso ma non perso, e la sessione non è nel catalogo.
    assert_eq!(
        hub.suspension(INSTANCE).expect("adapter sospeso").reason(),
        SuspensionReason::ProvenanceViolation
    );
    assert_eq!(
        hub.adapter_state(ADAPTER),
        Some(totum_daemon::adapter_host::HostState::Ready)
    );
    assert!(
        record(&hub, "sess.started.1").is_none(),
        "un descrittore violato non entra nel catalogo"
    );
    assert_eq!(
        hub.take_log_events(),
        [Event::SessionStartUncertain(session_log(
            CONTROLLER, &stray, None
        ))]
    );

    // Un avvio successivo sullo stesso adapter riceve `suspended`.
    denied(
        hub.start_session(CONTROLLER, start("cmd.after.suspend", &alpha, PROMPT, true)),
        AuthzError::Suspended {
            reason: SuspensionReason::ProvenanceViolation,
        },
    );
    not_registered(&hub, "cmd.after.suspend");
    assert_eq!(start_log(&scratch).len(), 1);

    let journal = hub.close().expect("hub chiuso");
    assert_eq!(
        kinds(&command_events(&journal, "cmd.stray")),
        ["accepted", "dispatched", "startResolved"]
    );
}

/// Un adapter che si perde con un avvio in corso chiude subito quel comando
/// come `outcomeUnknown` con `connectionLost`, senza sessione; la sessione
/// che stava nascendo non si inventa e un avvio successivo trova l'adapter
/// non pronto.
#[test]
fn an_adapter_lost_with_a_start_in_course_closes_it_as_uncertain() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let crash = project(&scratch, "proj.crash");
    let alpha = project(&scratch, "proj.alpha");
    let mut hub = started_hub(&scratch, &[crash.clone(), alpha.clone()]);
    phone(&mut hub, CONTROLLER);

    let receipt = hub
        .start_session(CONTROLLER, start("cmd.crash", &crash, PROMPT, true))
        .expect("avvio");
    assert_eq!(receipt.state, CommandState::Dispatched);
    pump_until(&mut hub, "the adapter to be lost", |hub| {
        hub.adapter_state(ADAPTER) != Some(totum_daemon::adapter_host::HostState::Ready)
    });
    let unknown = found(&hub, "cmd.crash");
    assert_eq!(unknown.state, CommandState::OutcomeUnknown, "{unknown:?}");
    assert_eq!(
        unknown.outcome,
        Some(OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::ConnectionLost
        })
    );
    assert!(unknown.session_id.is_none());
    assert!(
        record(&hub, "sess.started.1").is_none(),
        "una sessione nata e non dichiarata non si inventa"
    );
    assert_eq!(
        hub.take_log_events(),
        [Event::SessionStartUncertain(session_log(
            CONTROLLER, &crash, None
        ))]
    );

    // Senza adapter pronto il prodotto non è disponibile.
    let receipt = hub
        .start_session(CONTROLLER, start("cmd.after-loss", &alpha, PROMPT, true))
        .expect("rifiuto");
    refusal(
        &receipt,
        ErrorCode::TargetUnavailable,
        "productUnavailable",
        true,
    );
    not_registered(&hub, "cmd.after-loss");

    let journal = hub.close().expect("hub chiuso");
    assert_eq!(
        kinds(&command_events(&journal, "cmd.crash")),
        ["accepted", "dispatched", "outcomeUnknown"]
    );
}

/// Alla riapertura un `accepted` mai consegnato diventa `cancelled` e un
/// `dispatched` senza esito `outcomeUnknown`; le ricevute conclusse sono
/// ricostruite identiche dal replay, con l'identificatore della sessione.
#[test]
fn a_reopen_cancels_accepted_starts_makes_dispatched_ones_uncertain_and_replays_the_receipts() {
    if skip_if_elevated() {
        return;
    }
    // Una vita: un avvio riuscito, uno fallito, uno incerto e uno ancora in
    // corso.
    let scratch = Scratch::new();
    let alpha = project(&scratch, "proj.alpha");
    let fail = project(&scratch, "proj.fail");
    let uncertain = project(&scratch, "proj.uncertain");
    let slow = project(&scratch, "proj.slow");
    let projects = [alpha.clone(), fail.clone(), uncertain.clone(), slow.clone()];
    let mut hub = started_hub(&scratch, &projects);
    phone(&mut hub, CONTROLLER);
    hub.start_session(CONTROLLER, start("cmd.replay.alpha", &alpha, PROMPT, true))
        .expect("avvio");
    pump_until(&mut hub, "the started session", |hub| {
        state(hub, "cmd.replay.alpha") == Some(CommandState::Succeeded)
    });
    let succeeded = found(&hub, "cmd.replay.alpha");
    assert!(succeeded.session_id.is_some());
    hub.start_session(CONTROLLER, start("cmd.replay.fail", &fail, PROMPT, true))
        .expect("avvio");
    pump_until(&mut hub, "the failed result", |hub| {
        state(hub, "cmd.replay.fail") == Some(CommandState::Failed)
    });
    let failed = found(&hub, "cmd.replay.fail");
    hub.start_session(
        CONTROLLER,
        start("cmd.replay.uncertain", &uncertain, PROMPT, true),
    )
    .expect("avvio");
    pump_until(&mut hub, "the uncertain result", |hub| {
        state(hub, "cmd.replay.uncertain") == Some(CommandState::OutcomeUnknown)
    });
    let unknown = found(&hub, "cmd.replay.uncertain");
    let pending = hub
        .start_session(CONTROLLER, start("cmd.replay.slow", &slow, PROMPT, true))
        .expect("avvio");
    assert_eq!(pending.state, CommandState::Dispatched);
    assert_eq!(start_log(&scratch).len(), 4);

    // Riapertura sullo stesso journal: le ricevute conclusse sono le stesse.
    hub.close().expect("hub chiuso");
    let hub = reopened(&scratch, &projects);
    assert_eq!(found(&hub, "cmd.replay.alpha"), succeeded);
    assert_eq!(found(&hub, "cmd.replay.fail"), failed);
    assert_eq!(found(&hub, "cmd.replay.uncertain"), unknown);
    // Quello in corso, consegnato e non concluso, è incerto per la perdita.
    let lost = found(&hub, "cmd.replay.slow");
    assert_eq!(lost.state, CommandState::OutcomeUnknown);
    assert_eq!(
        lost.outcome,
        Some(OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::ConnectionLost
        })
    );
    assert!(lost.session_id.is_none());
    // La sessione nata resta nel catalogo con il progetto dell'operazione.
    let record = record(&hub, "sess.started.1").expect("la sessione nata è nel catalogo");
    assert_eq!(record.project_id, alpha.project_id);
    assert_eq!(record.mode, SessionMode::Managed);
    // E la consultazione resta del controller che ha registrato i comandi.
    assert!(matches!(
        hub.lookup_for(OTHER, &command("cmd.replay.alpha")).result,
        CommandLookupOutcome::NotFound
    ));
    hub.close().expect("hub chiuso");

    // Un `accepted` mai consegnato diventa `cancelled` e un `dispatched` senza
    // esito `outcomeUnknown`: i documenti sono quelli che l'hub scrive, con il
    // solo digest del prompt.
    let scratch = Scratch::new();
    let listed = project(&scratch, "proj.alpha");
    let digest = "ab".repeat(32);
    let accepted = |id: &str| {
        format!(
            r#"{{"domain":"commands","schemaVersion":1,"event":{{"kind":"accepted","commandId":"{id}","submission":{{"productId":"{PRODUCT}","projectId":"{}","promptDigest":"{digest}","controllerId":"{CONTROLLER}"}}}}}}"#,
            listed.project_id
        )
    };
    let dispatched = r#"{"domain":"commands","schemaVersion":1,"event":{"kind":"dispatched","commandId":"cmd.never.resolved","operationId":"totum.op.cmd.never.resolved"}}"#;
    let mut journal = open_journal(&scratch);
    for document in [
        accepted("cmd.never.sent"),
        accepted("cmd.never.resolved"),
        dispatched.to_owned(),
    ] {
        journal
            .append(&[document.as_bytes()])
            .expect("documento nel journal");
    }
    drop(journal);
    let hub = reopened(&scratch, std::slice::from_ref(&listed));
    let cancelled = found(&hub, "cmd.never.sent");
    assert_eq!(cancelled.state, CommandState::Cancelled, "{cancelled:?}");
    assert!(cancelled.outcome.is_none() && cancelled.error.is_none());
    assert!(cancelled.session_id.is_none());
    let lost = found(&hub, "cmd.never.resolved");
    assert_eq!(lost.state, CommandState::OutcomeUnknown, "{lost:?}");
    assert_eq!(
        lost.outcome,
        Some(OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::ConnectionLost
        })
    );
    assert!(lost.session_id.is_none());
    hub.close().expect("hub chiuso");
}

/// `listProjects` elenca soltanto i progetti che il controller può avviare,
/// in ordine di identificativo, con gli agenti pronti; chi non ha l'azione o
/// non ha classe `high` riceve un elenco vuoto; un elenco che non sta in un
/// messaggio è accorciato e dichiarato `truncated`.
#[test]
fn list_projects_is_filtered_ordered_and_truncated() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let gamma = labelled(&scratch, "proj.gamma", "Gamma");
    let alpha = project(&scratch, "proj.alpha");
    let beta = labelled(&scratch, "proj.beta", "Beta");
    let mut hub = started_hub(&scratch, &[gamma.clone(), alpha.clone(), beta.clone()]);

    phone(&mut hub, CONTROLLER);
    let list = hub.list_projects(CONTROLLER).expect("elenco");
    let mut sorted = [&alpha, &beta, &gamma]
        .map(|project| project.project_id.as_str())
        .to_vec();
    sorted.sort_unstable();
    assert_eq!(
        list.projects
            .iter()
            .map(|project| project.project_id.as_str())
            .collect::<Vec<_>>(),
        sorted,
        "voci in ordine di projectId"
    );
    assert!(!list.truncated);
    let mut expected: Vec<(&str, &str)> = [&alpha, &beta, &gamma]
        .iter()
        .map(|project| (project.project_id.as_str(), project.label()))
        .collect();
    expected.sort_unstable();
    assert_eq!(
        list.projects
            .iter()
            .map(|project| {
                (
                    project.project_id.as_str(),
                    project.label.as_deref().unwrap_or_default(),
                )
            })
            .collect::<Vec<_>>(),
        expected,
        "a ogni identificativo la sua etichetta"
    );
    for project in &list.projects {
        assert_eq!(project.agents.len(), 1);
        assert_eq!(project.agents[0].as_str(), PRODUCT);
    }

    // Soltanto il progetto concesso.
    register(
        &mut hub,
        "scoped",
        RiskClass::High,
        [Destination::Project(project_id(&alpha))],
        true,
    );
    let list = hub.list_projects("scoped").expect("elenco");
    assert_eq!(list.projects.len(), 1);
    assert_eq!(list.projects[0].project_id.as_str(), alpha.project_id);
    assert!(!list.truncated);

    // Senza l'azione, o con classe sotto `high`, un elenco vuoto.
    register(
        &mut hub,
        "no-action",
        RiskClass::High,
        [Destination::hub()],
        false,
    );
    let list = hub.list_projects("no-action").expect("elenco");
    assert!(list.projects.is_empty() && !list.truncated);
    register(
        &mut hub,
        "medium",
        RiskClass::Medium,
        [Destination::hub()],
        true,
    );
    let list = hub.list_projects("medium").expect("elenco");
    assert!(list.projects.is_empty() && !list.truncated);
    assert!(
        matches!(
            hub.list_projects("nobody"),
            Err(HubError::UnknownController)
        ),
        "un controller sconosciuto non ha un elenco"
    );
    assert!(
        start_log(&scratch).is_empty() && hub.take_log_events().is_empty(),
        "l'elenco non avvia nulla e non scrive nel log"
    );
    hub.close().expect("hub chiuso");

    // Sessantaquattro progetti con etichette di 256 caratteri non stanno in un
    // messaggio: l'elenco è accorciato dal fondo, nell'ordine, e lo dichiara.
    let scratch = Scratch::new();
    let wide = "\u{1F600}".repeat(256);
    let mut projects = Vec::new();
    for index in 0..64 {
        projects.push(labelled(&scratch, &format!("p{index:02}"), &wide));
    }
    let mut sorted: Vec<String> = projects
        .iter()
        .map(|project| project.project_id.clone())
        .collect();
    sorted.sort_unstable();
    let mut hub = started_hub(&scratch, &projects);
    phone(&mut hub, CONTROLLER);
    let list = hub.list_projects(CONTROLLER).expect("elenco");
    assert!(list.truncated, "l'elenco completo non sta in un messaggio");
    assert!(!list.projects.is_empty() && list.projects.len() < 64);
    assert_eq!(
        list.projects
            .iter()
            .map(|project| project.project_id.to_string())
            .collect::<Vec<_>>(),
        sorted[..list.projects.len()],
        "restano i primi dell'ordine"
    );

    // Ciò che resta sta in un messaggio, anche con identificativi lunghi.
    let mut envelope = Envelope::new(
        ApiSurface::Controller,
        ADMIN_SURFACE_VERSION,
        MessageId::new("m".repeat(128)).expect("identificativo"),
        MessageType::ProjectList,
    );
    envelope.correlation_id = Some(CorrelationId::new("c".repeat(128)).expect("correlazione"));
    let message = Message {
        envelope,
        body: Body::Controller(ControllerMessage::ProjectList(list.clone())),
    };
    let text = totum_contract::encode(&message).expect("l'elenco sta in un messaggio");
    assert!(text.len() <= MAX_MESSAGE_BYTES, "{} byte", text.len());
    hub.close().expect("hub chiuso");
}

/// Un campo `path` mandato dal telefono si ignora: il `cwd` che arriva
/// all'adapter è quello dell'elenco. Percorso e prompt non raggiungono mai il
/// journal, i log o i messaggi verso il controller; nel journal resta il solo
/// digest del prompt.
#[test]
fn a_sentinel_path_is_ignored_the_cwd_is_the_listed_one_and_nothing_of_path_or_prompt_is_retained()
{
    if skip_if_elevated() {
        return;
    }
    const SENTINEL_PATH: &str = "/sentinella/del/percorso/che/il/telefono/ha/mandato";
    const SENTINEL_PROMPT: &str = "SENTINELLA-DEL-PROMPT scrivi sopra il repository";
    let scratch = Scratch::new();
    let project = project(&scratch, "proj.alpha");
    let mut hub = started_hub(&scratch, std::slice::from_ref(&project));
    phone(&mut hub, CONTROLLER);

    // Il documento porta un `path` che il contratto non legge.
    let document = json!({
        "surface": "controller",
        "version": { "major": 1, "minor": 0 },
        "id": "phone.1",
        "type": "startSession",
        "commandId": "cmd.sentinel",
        "productId": PRODUCT,
        "projectId": project.project_id,
        "prompt": SENTINEL_PROMPT,
        "confirmed": true,
        "path": SENTINEL_PATH,
    });
    let message = decode(document.to_string().as_bytes()).expect("documento valido");
    let Body::Controller(ControllerMessage::StartSession(decoded)) = message.body else {
        panic!("attesto uno startSession: {:?}", message.body);
    };
    let receipt = hub.start_session(CONTROLLER, decoded).expect("avvio");
    assert_eq!(receipt.state, CommandState::Dispatched);
    pump_until(&mut hub, "the started session", |hub| {
        state(hub, "cmd.sentinel") == Some(CommandState::Succeeded)
    });
    let session = found(&hub, "cmd.sentinel")
        .session_id
        .expect("la sessione nata");

    // L'adapter ha ricevuto il percorso dell'elenco, mai la sentinella.
    let log = start_log(&scratch);
    assert_eq!(log.len(), 1, "{log:?}");
    assert_eq!(log[0]["cwd"], json!(project.path));
    assert_eq!(log[0]["prompt"], json!(SENTINEL_PROMPT));

    // I messaggi dell'hub verso il controller non portano né il percorso
    // dell'elenco, né quello mandato dal telefono, né il prompt.
    let documents = snapshot_documents(&mut hub);
    let stream = documents
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    for sentinel in [SENTINEL_PATH, SENTINEL_PROMPT, project.path.as_str()] {
        assert!(
            !stream.contains(sentinel),
            "{sentinel:?} nello stream: {stream}"
        );
    }
    assert_eq!(
        last_view(&documents, &session)["session"]["projectId"],
        json!(project.project_id)
    );

    // Il log nomina soltanto identificativi.
    let events = hub.take_log_events();
    assert_eq!(
        events,
        [Event::SessionStarted(session_log(
            CONTROLLER,
            &project,
            Some(&session)
        ))]
    );
    for event in &events {
        let record = event.record().expect("record scrivibile");
        assert_eq!(
            record.project().map(|id| id.as_str()),
            Some(project.project_id.as_str())
        );
        assert_eq!(
            record.session().map(|id| id.as_str()),
            Some(session.as_str())
        );
        assert!(record.request().is_none());
    }

    // Altri due avvii, con lo stesso prompt e con un prompt diverso, servono
    // a confrontare i digest: uno per volta, perché un controller ha al più
    // un avvio in corso.
    for (command_id, prompt) in [
        ("cmd.sentinel.again", SENTINEL_PROMPT),
        ("cmd.sentinel.other", "un altro prompt"),
    ] {
        let receipt = hub
            .start_session(CONTROLLER, start(command_id, &project, prompt, true))
            .expect("avvio");
        assert_eq!(receipt.state, CommandState::Dispatched, "{receipt:?}");
        pump_until(&mut hub, "the other starts", |hub| {
            state(hub, command_id) == Some(CommandState::Succeeded)
        });
    }

    // Il journal non conserva né il percorso né il prompt: dell'avvio resta
    // il digest, lo stesso per lo stesso prompt.
    let journal = hub.close().expect("hub chiuso");
    for payload in payloads(&journal) {
        for sentinel in [SENTINEL_PATH, SENTINEL_PROMPT, project.path.as_str()] {
            assert!(
                !payload
                    .windows(sentinel.len())
                    .any(|window| window == sentinel.as_bytes()),
                "{sentinel:?} nel journal"
            );
        }
    }
    let accepted = &command_events(&journal, "cmd.sentinel")[0];
    assert_eq!(accepted["kind"], json!("accepted"));
    let submission = &accepted["submission"];
    assert!(submission.get("prompt").is_none(), "{submission}");
    let digest = submission["promptDigest"]
        .as_str()
        .expect("digest del prompt");
    assert_eq!(digest.len(), 64);
    assert!(
        digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')),
        "{digest}"
    );
    let digest_of = |id: &str| {
        command_events(&journal, id)[0]["submission"]["promptDigest"]
            .as_str()
            .expect("digest del prompt")
            .to_owned()
    };
    assert_eq!(
        digest_of("cmd.sentinel.again"),
        digest,
        "lo stesso prompt dà lo stesso digest"
    );
    assert_ne!(
        digest_of("cmd.sentinel.other"),
        digest,
        "un prompt diverso dà un digest diverso"
    );
}
