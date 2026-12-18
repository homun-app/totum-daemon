//! Prove D8-P4 del dispatch dei comandi sopra l'host D6, con il riferimento
//! sintetico: autorizzazione, ricevuta, deduplicazione, scadenza e
//! riconciliazione dal journal.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use totum_contract::error::ErrorCode;
use totum_contract::ids::{CommandId, ProductId, RequestId, SessionId, TechnicalSurfaceId};
use totum_contract::surface_b::{
    ActionDigest, CommandBody, CommandLookupOutcome, CommandState, CommandSubmit, RequestKind,
    RiskClass, StructuredAction,
};
use totum_contract::surface_c::OperationOutcome;
use totum_daemon::adapter_host::{AdapterHost, HostConfig};
use totum_daemon::authz::{Authorization, Authorizer, Grant, Policy, Provenance, RequestDraft};
use totum_daemon::command_dispatch::{Commands, DispatchError, dispatch, replay};
use totum_daemon::journal::Journal;
use totum_daemon::platform::{self, LockedRoot, PlatformError};

/// Pazienza con cui una prova ritrova libera la radice che ha appena
/// rilasciato, e intervallo fra due tentativi.
const REOPEN_PATIENCE: Duration = Duration::from_secs(5);
const REOPEN_POLL: Duration = Duration::from_millis(10);

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/d8-dispatch-tests");
        std::fs::create_dir_all(&base).expect("directory di prova");
        let path = base.join(format!(
            "{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("radice di prova");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn executable() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_totum-reference-adapter"))
}

fn host(mode: &str) -> AdapterHost {
    let mut config = HostConfig::new(
        executable(),
        ProductId::new("reference").expect("prodotto sintetico"),
        TechnicalSurfaceId::new("synthetic").expect("superficie sintetica"),
    )
    .expect("configurazione dell'host");
    if mode != "normal" {
        config.arguments.push(mode.into());
    }
    let mut host = AdapterHost::new(config);
    host.start().expect("avvio dell'adapter di riferimento");
    host
}

fn open_journal(root: &Path) -> Journal {
    opened(
        platform::lock(platform::prepare_root(root).expect("radice verificata"))
            .expect("lock della radice"),
    )
}

/// Riapre il journal di una radice che questa prova ha appena rilasciato.
///
/// Dal D15 (AD-051) l'host avvia gli adapter con una chiusura `pre_exec` —
/// l'azzeramento della maschera dei segnali — e `Command` passa da
/// `posix_spawn` a `fork`+`exec`. Fra `fork` ed `exec` il figlio avviato da
/// **un'altra prova di questo stesso processo** possiede una copia di ogni
/// descrittore, compreso il `state.lock` di questa radice: `CLOEXEC` lo chiude
/// soltanto all'`exec` e fino a lì il lock resta tenuto, senza che nessuno
/// stia usando la radice. La finestra si chiude da sola con l'`exec`, quindi
/// qui `AlreadyRunning` si ritenta entro [`REOPEN_PATIENCE`] invece di essere
/// letto come un'istanza viva. La prima apertura di una radice non lo teme:
/// di quel lock non esisteva alcun descrittore prima.
fn reopen_journal(root: &Path) -> Journal {
    let deadline = Instant::now() + REOPEN_PATIENCE;
    loop {
        let verified = platform::prepare_root(root).expect("radice verificata");
        match platform::lock(verified) {
            Ok(locked) => return opened(locked),
            Err(PlatformError::AlreadyRunning { .. }) if Instant::now() < deadline => {
                thread::sleep(REOPEN_POLL);
            }
            Err(error) => panic!("lock della radice: {error}"),
        }
    }
}

fn opened(locked: LockedRoot) -> Journal {
    Journal::open(locked.share())
        .expect("apertura del journal")
        .0
}

fn session(value: &str) -> SessionId {
    value.parse().expect("identificatore di sessione")
}

fn digest() -> ActionDigest {
    "0123456789abcdef0123456789abcdef"
        .parse()
        .expect("impronta sintetica")
}

/// Token di autorizzazione per una risposta alla sessione indicata.
fn authorization(session_id: &SessionId, request_id: &str) -> Authorization {
    let mut authz = Authorizer::new(
        Policy::conservative()
            .with_action_class(&digest(), RiskClass::Low)
            .with_minimum(RequestKind::Input, RiskClass::Low),
    );
    let admission = authz
        .admit(
            "ref.adapter",
            Provenance::Verified,
            RequestDraft {
                request_id: request_id.parse().expect("richiesta"),
                session_id: session_id.clone(),
                project: None,
                session_revision: 1,
                kind: RequestKind::Input,
                action: StructuredAction {
                    description: "Answer the runtime input request".to_owned(),
                    digest: digest(),
                },
                explanation: None,
                expires_at_unix_ms: None,
                reported_risk: Some(RiskClass::Low),
            },
            Instant::now(),
        )
        .expect("richiesta ammessa");
    let grant = Grant::new("controller-1", RiskClass::High)
        .with_session(session_id.clone())
        .with_kind(RequestKind::Input);
    authz
        .authorize(&admission, &grant, false)
        .expect("decisione autorizzata")
}

fn reply(command_id: &str, text: &str, expires_at_unix_ms: Option<u64>) -> CommandSubmit {
    CommandSubmit {
        command_id: command_id.parse::<CommandId>().expect("comando"),
        session_id: session("sess.two"),
        expires_at_unix_ms,
        command: CommandBody::Reply {
            request_id: "request-1".parse::<RequestId>().expect("richiesta"),
            request_revision: 1,
            action_digest: digest(),
            confirmed: false,
            text: text.to_owned(),
        },
    }
}

#[test]
fn d8_a_command_is_authorized_dispatched_and_not_repeated() {
    if totum_daemon::platform::is_elevated().expect("rilevamento dell'elevazione") {
        eprintln!("prova saltata: esecuzione elevata, la radice di stato verrebbe rifiutata");
        return;
    }
    let scratch = Scratch::new();
    let mut journal = open_journal(&scratch.0.join("state"));
    let mut host = host("normal");
    host.discover("disc.one".parse().expect("discovery"))
        .expect("discovery");
    host.attach(&session("sess.two")).expect("attach");

    let mut commands = Commands::new();
    let auth = authorization(&session("sess.two"), "request-1");
    let receipt = dispatch(
        &mut commands,
        &mut journal,
        &mut host,
        &auth,
        reply("cmd.one", "yes", None),
        1_000,
    )
    .expect("dispatch riuscito");
    assert_eq!(receipt.state, CommandState::Succeeded);
    assert!(matches!(
        receipt.outcome,
        Some(OperationOutcome::Succeeded { .. })
    ));
    assert!(receipt.error.is_none());

    let after_first = journal.statistics().expect("statistiche").high_water;
    let lookup = commands.lookup(&"cmd.one".parse().expect("comando"));
    match lookup.result {
        CommandLookupOutcome::Found { receipt } => {
            assert_eq!(receipt.state, CommandState::Succeeded);
        }
        CommandLookupOutcome::NotFound => panic!("comando registrato"),
    }

    // Lo stesso comando dopo una riconnessione: una sola dispatch.
    let repeated = dispatch(
        &mut commands,
        &mut journal,
        &mut host,
        &auth,
        reply("cmd.one", "yes", None),
        2_000,
    )
    .expect("ripetizione ammessa");
    assert_eq!(repeated.state, CommandState::Succeeded);
    assert_eq!(
        journal.statistics().expect("statistiche").high_water,
        after_first,
        "la ripetizione non produce nuovi eventi"
    );

    // Lo stesso identificativo con un payload diverso.
    let conflict = dispatch(
        &mut commands,
        &mut journal,
        &mut host,
        &auth,
        reply("cmd.one", "no", None),
        3_000,
    );
    assert!(matches!(conflict, Err(DispatchError::IdempotencyConflict)));

    // Un comando scaduto non raggiunge l'adapter.
    let expired = dispatch(
        &mut commands,
        &mut journal,
        &mut host,
        &auth,
        reply("cmd.two", "late", Some(10)),
        20,
    )
    .expect("scadenza registrata");
    assert_eq!(expired.state, CommandState::Expired);
    assert_eq!(
        expired.error.as_ref().map(|error| error.code),
        Some(ErrorCode::RequestExpired)
    );

    host.restart().expect("riavvio dell'adapter");
    assert!(commands.reconcile().expect("riconciliazione").is_empty());
    host.stop().expect("arresto cooperativo");

    let live = commands.clone();
    drop(journal);
    let journal = reopen_journal(&scratch.0.join("state"));
    let mut rebuilt = Commands::new();
    replay(&journal, &mut rebuilt).expect("replay del journal");
    assert_eq!(rebuilt, live);
}

#[test]
fn d8_an_accepted_command_that_never_left_the_hub_is_cancelled_at_restart() {
    if totum_daemon::platform::is_elevated().expect("rilevamento dell'elevazione") {
        eprintln!("prova saltata: esecuzione elevata, la radice di stato verrebbe rifiutata");
        return;
    }
    let scratch = Scratch::new();
    let mut journal = open_journal(&scratch.0.join("state"));
    let mut host = host("normal");
    host.discover("disc.one".parse().expect("discovery"))
        .expect("discovery");
    // La sessione uno dichiara `receiveApproval` ma non `decideApproval`:
    // l'host rifiuta l'operazione e il comando resta accettato.
    host.attach(&session("sess.one")).expect("attach");

    let mut authz = Authorizer::new(
        Policy::conservative()
            .with_action_class(&digest(), RiskClass::Low)
            .with_minimum(RequestKind::Approval, RiskClass::Low),
    );
    let admission = authz
        .admit(
            "ref.adapter",
            Provenance::Verified,
            RequestDraft {
                request_id: "request-1".parse().expect("richiesta"),
                session_id: session("sess.one"),
                project: None,
                session_revision: 1,
                kind: RequestKind::Approval,
                action: StructuredAction {
                    description: "Run the project test suite".to_owned(),
                    digest: digest(),
                },
                explanation: None,
                expires_at_unix_ms: None,
                reported_risk: Some(RiskClass::Low),
            },
            Instant::now(),
        )
        .expect("richiesta ammessa");
    let grant = Grant::new("controller-1", RiskClass::High)
        .with_session(session("sess.one"))
        .with_kind(RequestKind::Approval);
    let auth = authz
        .authorize(&admission, &grant, false)
        .expect("decisione autorizzata");

    let mut commands = Commands::new();
    let submit = CommandSubmit {
        command_id: "cmd.one".parse().expect("comando"),
        session_id: session("sess.one"),
        expires_at_unix_ms: None,
        command: CommandBody::Approve {
            request_id: "request-1".parse().expect("richiesta"),
            request_revision: 1,
            action_digest: digest(),
            confirmed: false,
        },
    };
    let error = dispatch(&mut commands, &mut journal, &mut host, &auth, submit, 1_000)
        .expect_err("l'host rifiuta una capability che la sessione non dichiara");
    assert!(matches!(error, DispatchError::Host(_)));
    let record = commands
        .get(&"cmd.one".parse().expect("comando"))
        .expect("comando registrato");
    assert_eq!(record.state(), CommandState::Accepted);

    let events = commands.reconcile().expect("riconciliazione");
    assert_eq!(events.len(), 1);
    for event in &events {
        totum_daemon::command_dispatch::append(&mut journal, event).expect("evento journalato");
    }
    let record = commands
        .get(&"cmd.one".parse().expect("comando"))
        .expect("comando registrato");
    assert_eq!(record.state(), CommandState::Cancelled);

    host.restart().expect("riavvio dell'adapter");
    host.stop().expect("arresto cooperativo");

    let live = commands.clone();
    drop(journal);
    let journal = reopen_journal(&scratch.0.join("state"));
    let mut rebuilt = Commands::new();
    replay(&journal, &mut rebuilt).expect("replay del journal");
    assert_eq!(rebuilt, live);
}

#[test]
fn d8_a_crash_after_acceptance_leaves_the_outcome_unknown() {
    if totum_daemon::platform::is_elevated().expect("rilevamento dell'elevazione") {
        eprintln!("prova saltata: esecuzione elevata, la radice di stato verrebbe rifiutata");
        return;
    }
    let scratch = Scratch::new();
    let mut journal = open_journal(&scratch.0.join("state"));
    let mut host = host("crash-after-ack");
    host.discover("disc.one".parse().expect("discovery"))
        .expect("discovery");
    host.attach(&session("sess.two")).expect("attach");

    let mut commands = Commands::new();
    let auth = authorization(&session("sess.two"), "request-1");
    let receipt = dispatch(
        &mut commands,
        &mut journal,
        &mut host,
        &auth,
        reply("cmd.one", "yes", None),
        1_000,
    )
    .expect("dispatch con esito incerto");
    assert_eq!(receipt.state, CommandState::OutcomeUnknown);
    assert!(matches!(
        receipt.outcome,
        Some(OperationOutcome::OutcomeUnknown { .. })
    ));
    assert!(receipt.error.is_none());

    host.stop().expect("arresto cooperativo");
}
