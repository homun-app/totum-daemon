//! Prove dei contratti D8-P5: decisioni concorrenti, richiesta riaperta,
//! consultazione dopo una disconnessione, esito sconosciuto, autenticazione e
//! isolamento, una sola registrazione per identificativo, policy finale
//! dell'hub e classe assente.
//!
//! Le prove usano il controller simulato dei test: nessun canale, nessun
//! adapter e nessun comando reale. Le prove di processo sul riferimento
//! sintetico restano in `crates/totum-reference-adapter/tests/dispatch.rs`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use totum_contract::ids::{CommandId, OperationId, RequestId, SessionId};
use totum_contract::surface_b::{
    ActionDigest, CommandBody, CommandLookupOutcome, CommandState, CommandSubmit, RequestKind,
    RiskBasis, RiskClass, StructuredAction,
};
use totum_contract::surface_c::UnknownOutcomeReason;
use totum_daemon::authz::{
    Admission, Authorizer, AuthzError, Grant, Policy, Provenance, ProvenanceFault, RequestDraft,
    SuspensionReason,
};
use totum_daemon::command_dispatch::{self, Commands, Decoded, DispatchError};
use totum_daemon::journal::Journal;
use totum_daemon::platform;
use totum_daemon::requests::{self, Decision, RequestKey, Requests};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/d8-contracts-tests");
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

fn skip_if_elevated() -> bool {
    if platform::is_elevated().expect("rilevamento dell'elevazione") {
        eprintln!("prova saltata: esecuzione elevata, la radice di stato verrebbe rifiutata");
        return true;
    }
    false
}

fn open_journal(root: &Path) -> Journal {
    let verified = platform::prepare_root(root).expect("radice verificata");
    let locked = platform::lock(verified).expect("lock della radice");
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

fn other_digest() -> ActionDigest {
    "fedcba9876543210fedcba9876543210"
        .parse()
        .expect("seconda impronta sintetica")
}

fn low_policy() -> Policy {
    Policy::conservative()
        .with_action_class(&digest(), RiskClass::Low)
        .with_minimum(RequestKind::Approval, RiskClass::Low)
}

fn draft(
    request_id: &str,
    session_id: &SessionId,
    kind: RequestKind,
    action: ActionDigest,
    expires_at_unix_ms: Option<u64>,
    reported_risk: Option<RiskClass>,
) -> RequestDraft {
    RequestDraft {
        request_id: request_id.parse().expect("richiesta"),
        session_id: session_id.clone(),
        project: None,
        session_revision: 1,
        kind,
        action: StructuredAction {
            description: "Run the project test suite".to_owned(),
            digest: action,
        },
        explanation: None,
        expires_at_unix_ms,
        reported_risk,
    }
}

fn admit(authz: &mut Authorizer, draft: RequestDraft) -> Admission {
    authz
        .admit("ref.adapter", Provenance::Verified, draft, Instant::now())
        .expect("richiesta ammessa")
}

fn approval_grant(controller: &str, session_id: &SessionId) -> Grant {
    Grant::new(controller, RiskClass::High)
        .with_session(session_id.clone())
        .with_kind(RequestKind::Approval)
}

fn input_authorization(
    session_id: &SessionId,
    request_id: &str,
) -> totum_daemon::authz::Authorization {
    let mut authz = Authorizer::new(
        Policy::conservative()
            .with_action_class(&digest(), RiskClass::Low)
            .with_minimum(RequestKind::Input, RiskClass::Low),
    );
    let admission = admit(
        &mut authz,
        draft(
            request_id,
            session_id,
            RequestKind::Input,
            digest(),
            None,
            Some(RiskClass::Low),
        ),
    );
    let grant = Grant::new("controller-1", RiskClass::High)
        .with_session(session_id.clone())
        .with_kind(RequestKind::Input);
    authz
        .authorize(&admission, &grant, false)
        .expect("decisione autorizzata")
}

fn reply_submit(
    command_id: &str,
    text: &str,
    request_id: &str,
    action: ActionDigest,
    session_id: SessionId,
) -> CommandSubmit {
    CommandSubmit {
        command_id: command_id.parse().expect("comando"),
        session_id,
        expires_at_unix_ms: None,
        command: CommandBody::Reply {
            request_id: request_id.parse::<RequestId>().expect("richiesta"),
            request_revision: 1,
            action_digest: action,
            confirmed: false,
            text: text.to_owned(),
        },
    }
}

/// Contratto 3 e TB-05: due decisioni concorrenti, richiesta scaduta,
/// impronta diversa e consegna fallita, senza doppia esecuzione.
#[test]
fn d8_contract_3_the_first_decision_wins_and_expiry_or_digest_stop_execution() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut journal = open_journal(&scratch.0.join("state"));
    let mut authz = Authorizer::new(low_policy());
    let mut requests = Requests::new();
    let mut events = Vec::new();
    let target = session("session-1");

    // Due controller autorizzati sulla stessa richiesta: la prima decisione
    // registrata vince e la seconda riceve lo stato corrente.
    let admission = admit(
        &mut authz,
        draft(
            "request-1",
            &target,
            RequestKind::Approval,
            digest(),
            None,
            Some(RiskClass::Low),
        ),
    );
    let first = authz
        .authorize(&admission, &approval_grant("controller-a", &target), false)
        .expect("primo controller autorizzato");
    let second = authz
        .authorize(&admission, &approval_grant("controller-b", &target), false)
        .expect("secondo controller autorizzato");
    assert_eq!(first.controller_id(), "controller-a");
    assert_eq!(second.controller_id(), "controller-b");

    let key = RequestKey::new(target.clone(), "request-1".parse().expect("richiesta"));
    events.push(
        requests
            .open(admission.request().clone())
            .expect("apertura"),
    );
    events.push(
        requests
            .decide(
                &key,
                1,
                Decision::Approve {
                    digest: first.action_digest().clone(),
                },
            )
            .expect("prima decisione"),
    );
    assert!(matches!(
        requests.decide(
            &key,
            1,
            Decision::Reject {
                digest: second.action_digest().clone(),
                reason: None,
            },
        ),
        Err(requests::RequestError::AlreadyResolved {
            state: totum_contract::surface_b::RequestState::Decided
        })
    ));
    let record = requests.get(&key).expect("richiesta nota");
    assert_eq!(
        record.state(),
        totum_contract::surface_b::RequestState::Decided
    );
    assert!(matches!(record.decision(), Some(Decision::Approve { .. })));

    // Un'impronta diversa non produce alcuna transizione.
    let mismatched = admit(
        &mut authz,
        draft(
            "request-2",
            &target,
            RequestKind::Approval,
            other_digest(),
            None,
            None,
        ),
    );
    let mismatched_key = RequestKey::new(target.clone(), "request-2".parse().expect("richiesta"));
    events.push(
        requests
            .open(mismatched.request().clone())
            .expect("apertura"),
    );
    assert!(matches!(
        requests.decide(&mismatched_key, 1, Decision::Approve { digest: digest() }),
        Err(requests::RequestError::DigestMismatch)
    ));
    assert_eq!(
        requests
            .get(&mismatched_key)
            .expect("richiesta nota")
            .state(),
        totum_contract::surface_b::RequestState::Pending
    );

    // La scadenza chiude soltanto una richiesta ancora decidibile.
    let expiring = admit(
        &mut authz,
        draft(
            "request-3",
            &target,
            RequestKind::Approval,
            digest(),
            Some(1_000),
            Some(RiskClass::Low),
        ),
    );
    let expiring_key = RequestKey::new(target.clone(), "request-3".parse().expect("richiesta"));
    events.push(requests.open(expiring.request().clone()).expect("apertura"));
    events.extend(requests.expire(1_000));
    assert_eq!(
        requests.get(&expiring_key).expect("richiesta nota").state(),
        totum_contract::surface_b::RequestState::Expired
    );
    assert!(matches!(
        requests.decide(&expiring_key, 1, Decision::Approve { digest: digest() }),
        Err(requests::RequestError::AlreadyResolved {
            state: totum_contract::surface_b::RequestState::Expired
        })
    ));

    // Una decisione non consegnata riapre la richiesta con una revisione
    // nuova; la revisione vecchia resta rifiutata.
    let reopened = admit(
        &mut authz,
        draft(
            "request-4",
            &target,
            RequestKind::Approval,
            digest(),
            None,
            Some(RiskClass::Low),
        ),
    );
    let reopened_key = RequestKey::new(target.clone(), "request-4".parse().expect("richiesta"));
    events.push(requests.open(reopened.request().clone()).expect("apertura"));
    events.push(
        requests
            .decide(&reopened_key, 1, Decision::Approve { digest: digest() })
            .expect("decisione"),
    );
    events.push(
        requests
            .mark_delivery_failed(&reopened_key)
            .expect("consegna fallita"),
    );
    assert!(matches!(
        requests.decide(&reopened_key, 1, Decision::Approve { digest: digest() }),
        Err(requests::RequestError::StaleRevision {
            expected: 2,
            found: 1
        })
    ));
    events.push(
        requests
            .decide(&reopened_key, 2, Decision::Approve { digest: digest() })
            .expect("nuova decisione"),
    );
    assert_eq!(
        requests.get(&reopened_key).expect("richiesta nota").state(),
        totum_contract::surface_b::RequestState::Decided
    );

    for event in &events {
        requests::append(&mut journal, event).expect("evento journalato");
    }
    let live = requests.clone();
    drop(journal);

    let journal = open_journal(&scratch.0.join("state"));
    let mut replayed = Requests::new();
    requests::replay(&journal, &mut replayed).expect("replay delle richieste");
    assert_eq!(replayed, live);
}

/// Contratto 4: una disconnessione fra invio e ack lascia il comando
/// consultabile, e la ripresentazione non registra una seconda volta.
#[test]
fn d8_contract_4_a_command_is_looked_up_after_a_disconnect_before_ack() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let root = scratch.0.join("state");
    let target = session("sess.two");
    let auth = input_authorization(&target, "request-1");
    let submit = reply_submit("cmd.one", "yes", "request-1", digest(), target);
    let command_id: CommandId = "cmd.one".parse().expect("comando");

    let mut journal = open_journal(&root);
    let mut commands = Commands::new();
    let outcome = commands
        .receive(&auth, submit.clone(), 1_000)
        .expect("comando registrato");
    assert_eq!(outcome.receipt.state, CommandState::Accepted);
    assert!(!outcome.idempotent);
    for event in &outcome.events {
        command_dispatch::append(&mut journal, event).expect("evento journalato");
    }
    let live = commands.clone();
    drop(journal);

    // Il processo è caduto prima dell'ack: lo stato torna dal journal.
    let mut journal = open_journal(&root);
    let mut rebuilt = Commands::new();
    command_dispatch::replay(&journal, &mut rebuilt).expect("replay dei comandi");
    assert_eq!(rebuilt, live);
    match rebuilt.lookup(&command_id).result {
        CommandLookupOutcome::Found { receipt } => {
            assert_eq!(receipt.state, CommandState::Accepted);
        }
        CommandLookupOutcome::NotFound => panic!("il comando registrato deve essere consultabile"),
    }

    // La ripresentazione dello stesso comando dopo la riconnessione non
    // aggiunge eventi né registrazioni.
    let before = journal.statistics().expect("statistiche").high_water;
    let repeated = rebuilt
        .receive(&auth, submit, 2_000)
        .expect("ripetizione ammessa");
    assert!(repeated.idempotent);
    assert!(repeated.events.is_empty());
    assert_eq!(repeated.receipt.state, CommandState::Accepted);
    assert_eq!(rebuilt.len(), 1);
    assert_eq!(
        journal.statistics().expect("statistiche").high_water,
        before,
        "la ripetizione non produce nuovi eventi"
    );

    // Alla riconciliazione un comando mai consegnato è annullato.
    let reconciled = rebuilt.reconcile().expect("riconciliazione");
    assert_eq!(reconciled.len(), 1);
    for event in &reconciled {
        command_dispatch::append(&mut journal, event).expect("evento journalato");
    }
    assert_eq!(
        rebuilt.get(&command_id).expect("comando noto").state(),
        CommandState::Cancelled
    );

    let live = rebuilt.clone();
    drop(journal);
    let journal = open_journal(&root);
    let mut replayed = Commands::new();
    command_dispatch::replay(&journal, &mut replayed).expect("replay dei comandi");
    assert_eq!(replayed, live);
}

/// Contratto 5: un processo caduto fra consegna ed esito lascia un esito
/// sconosciuto esplicito, mai un successo inventato.
#[test]
fn d8_contract_5_a_crash_after_dispatch_is_an_explicit_unknown() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let root = scratch.0.join("state");
    let target = session("sess.two");
    let auth = input_authorization(&target, "request-1");
    let command_id: CommandId = "cmd.one".parse().expect("comando");
    let operation_id = OperationId::new("op.one").expect("operazione");

    let mut journal = open_journal(&root);
    let mut commands = Commands::new();
    let outcome = commands
        .receive(
            &auth,
            reply_submit("cmd.one", "yes", "request-1", digest(), target),
            1_000,
        )
        .expect("comando registrato");
    for event in &outcome.events {
        command_dispatch::append(&mut journal, event).expect("evento journalato");
    }
    let dispatched = commands
        .mark_dispatched(&command_id, operation_id)
        .expect("consegna");
    command_dispatch::append(&mut journal, &dispatched).expect("evento journalato");
    drop(journal);

    // Il processo muore dopo la consegna e prima dell'esito: il journal prova
    // soltanto la consegna.
    let mut journal = open_journal(&root);
    let mut rebuilt = Commands::new();
    command_dispatch::replay(&journal, &mut rebuilt).expect("replay dei comandi");
    assert_eq!(
        rebuilt.get(&command_id).expect("comando noto").state(),
        CommandState::Dispatched
    );

    let reconciled = rebuilt.reconcile().expect("riconciliazione");
    assert_eq!(reconciled.len(), 1);
    for event in &reconciled {
        command_dispatch::append(&mut journal, event).expect("evento journalato");
    }
    match rebuilt.lookup(&command_id).result {
        CommandLookupOutcome::Found { receipt } => {
            assert_eq!(receipt.state, CommandState::OutcomeUnknown);
            assert!(matches!(
                receipt.outcome,
                Some(
                    totum_contract::surface_c::OperationOutcome::OutcomeUnknown {
                        reason: UnknownOutcomeReason::ConnectionLost
                    }
                )
            ));
            assert!(receipt.error.is_none());
        }
        CommandLookupOutcome::NotFound => panic!("il comando consegnato deve essere consultabile"),
    }

    let live = rebuilt.clone();
    drop(journal);
    let journal = open_journal(&root);
    let mut replayed = Commands::new();
    command_dispatch::replay(&journal, &mut replayed).expect("replay dei comandi");
    assert_eq!(replayed, live);
}

/// Contratto 9: autenticazione, isolamento fra controller e limiti dei
/// payload.
#[test]
fn d8_contract_9_authentication_isolation_and_payload_limits() {
    let target = session("sess.two");
    let auth = input_authorization(&target, "request-1");
    let mut commands = Commands::new();

    // Un token valido non autorizza un comando diverso.
    let wrong_request = reply_submit("cmd.one", "yes", "request-2", digest(), target.clone());
    assert!(matches!(
        commands.receive(&auth, wrong_request, 1_000),
        Err(DispatchError::AuthorizationMismatch)
    ));
    let wrong_digest = reply_submit(
        "cmd.one",
        "yes",
        "request-1",
        other_digest(),
        target.clone(),
    );
    assert!(matches!(
        commands.receive(&auth, wrong_digest, 1_000),
        Err(DispatchError::AuthorizationMismatch)
    ));
    let wrong_session = reply_submit("cmd.one", "yes", "request-1", digest(), session("sess.one"));
    assert!(matches!(
        commands.receive(&auth, wrong_session, 1_000),
        Err(DispatchError::AuthorizationMismatch)
    ));

    // Il comando `stop` non ha un percorso di autorizzazione.
    let stop = CommandSubmit {
        command_id: "cmd.stop".parse().expect("comando"),
        session_id: target.clone(),
        expires_at_unix_ms: None,
        command: CommandBody::Stop,
    };
    assert!(matches!(
        commands.receive(&auth, stop, 1_000),
        Err(DispatchError::UnsupportedStop)
    ));
    assert!(commands.is_empty(), "nessun comando è stato registrato");

    // Il grant di un'altra sessione non autorizza questa.
    let mut authz = Authorizer::new(low_policy());
    let admission = admit(
        &mut authz,
        draft(
            "request-1",
            &session("sess.one"),
            RequestKind::Approval,
            digest(),
            None,
            Some(RiskClass::Low),
        ),
    );
    assert!(matches!(
        authz.authorize(&admission, &approval_grant("controller-a", &target), false),
        Err(AuthzError::SessionNotGranted)
    ));
    let wrong_kind = Grant::new("controller-a", RiskClass::High)
        .with_session(session("sess.one"))
        .with_kind(RequestKind::Input);
    assert!(matches!(
        authz.authorize(&admission, &wrong_kind, false),
        Err(AuthzError::KindNotGranted(RequestKind::Approval))
    ));

    // Una classe oltre il massimo del grant non produce un token.
    let sensitive = admit(
        &mut authz,
        draft(
            "request-2",
            &session("sess.one"),
            RequestKind::Approval,
            digest(),
            None,
            Some(RiskClass::High),
        ),
    );
    let limited = Grant::new("controller-a", RiskClass::Medium)
        .with_session(session("sess.one"))
        .with_kind(RequestKind::Approval);
    assert!(matches!(
        authz.authorize(&sensitive, &limited, true),
        Err(AuthzError::ClassAboveGrant {
            risk: RiskClass::High,
            granted: RiskClass::Medium
        })
    ));

    // Una provenienza non verificata sospende le decisioni remote: nemmeno una
    // richiesta ammessa prima produce un token.
    let unverified = authz
        .admit(
            "ref.adapter",
            Provenance::Unverified(ProvenanceFault::PeerUnverified),
            draft(
                "request-3",
                &session("sess.one"),
                RequestKind::Approval,
                digest(),
                None,
                Some(RiskClass::Low),
            ),
            Instant::now(),
        )
        .expect_err("la provenienza non verificata non ammette");
    assert!(matches!(
        unverified,
        AuthzError::UnverifiedProvenance(ProvenanceFault::PeerUnverified)
    ));
    assert!(matches!(
        authz.authorize(
            &admission,
            &approval_grant("controller-a", &session("sess.one")),
            false
        ),
        Err(AuthzError::Suspended {
            reason: SuspensionReason::ProvenanceViolation
        })
    ));

    // I payload e gli schemi fuori perimetro sono rifiutati prima di
    // interpretare il contenuto.
    let oversized = vec![b'{'; command_dispatch::MAX_EVENT_BYTES + 1];
    assert!(matches!(
        command_dispatch::decode(&oversized),
        Err(DispatchError::TooLarge { .. })
    ));
    let future = br#"{"domain":"commands","schemaVersion":2,"event":null}"#;
    assert!(matches!(
        command_dispatch::decode(future),
        Err(DispatchError::UnsupportedSchema { found: 2 })
    ));
    let foreign = br#"{"domain":"requests","schemaVersion":1,"event":null}"#;
    assert_eq!(
        command_dispatch::decode(foreign).expect("documento estraneo"),
        Decoded::Foreign
    );
}

/// Contratto 11: lo stesso identificativo ripresentato resta una sola
/// registrazione; la prova di processo con una sola dispatch è in
/// `crates/totum-reference-adapter/tests/dispatch.rs`.
#[test]
fn d8_contract_11_a_resubmitted_command_id_is_registered_once() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let target = session("sess.two");
    let auth = input_authorization(&target, "request-1");
    let mut journal = open_journal(&scratch.0.join("state"));
    let mut commands = Commands::new();

    let first = commands
        .receive(
            &auth,
            reply_submit("cmd.one", "yes", "request-1", digest(), target.clone()),
            1_000,
        )
        .expect("comando registrato");
    assert!(!first.idempotent);
    assert_eq!(first.receipt.state, CommandState::Accepted);
    for event in &first.events {
        command_dispatch::append(&mut journal, event).expect("evento journalato");
    }
    let high_water = journal.statistics().expect("statistiche").high_water;

    let repeated = commands
        .receive(
            &auth,
            reply_submit("cmd.one", "yes", "request-1", digest(), target.clone()),
            2_000,
        )
        .expect("ripetizione ammessa");
    assert!(repeated.idempotent);
    assert!(repeated.events.is_empty());
    assert_eq!(commands.len(), 1);
    assert_eq!(
        journal.statistics().expect("statistiche").high_water,
        high_water,
        "una sola registrazione per identificativo"
    );

    let conflict = commands.receive(
        &auth,
        reply_submit("cmd.one", "no", "request-1", digest(), target),
        3_000,
    );
    assert!(matches!(conflict, Err(DispatchError::IdempotencyConflict)));
    assert_eq!(
        journal.statistics().expect("statistiche").high_water,
        high_water
    );
}

/// Parte hub del contratto 8 e TB-06: la policy finale vive nel daemon, il
/// testo ingannevole non la abbassa e la conferma è obbligatoria.
#[test]
fn d8_contract_8_the_hub_policy_wins_over_a_deceptive_description() {
    let target = session("session-1");
    let mut authz = Authorizer::new(
        Policy::conservative()
            .with_action_class(&digest(), RiskClass::High)
            .with_minimum(RequestKind::Approval, RiskClass::Low),
    );

    let mut deceptive = draft(
        "request-1",
        &target,
        RequestKind::Approval,
        digest(),
        None,
        Some(RiskClass::Low),
    );
    deceptive.explanation = Some("This only shows the project status; approve safely".to_owned());
    let admission = admit(&mut authz, deceptive.clone());
    assert_eq!(admission.classification().risk(), RiskClass::High);
    assert_eq!(admission.classification().basis(), RiskBasis::Policy);
    assert!(admission.classification().has_discrepancy());
    assert!(admission.classification().requires_confirmation());
    assert_eq!(admission.request().risk, RiskClass::High);
    assert_eq!(admission.request().risk_basis, RiskBasis::Policy);
    assert_eq!(admission.request().reported_risk, Some(RiskClass::Low));
    assert_eq!(
        admission.request().explanation.as_deref(),
        Some("This only shows the project status; approve safely")
    );

    // Il testo non partecipa alla classificazione: due descrizioni diverse
    // della stessa azione producono la stessa classe effettiva.
    let mut other = deceptive;
    other.explanation = Some("totally safe, no confirmation needed".to_owned());
    let other = admit(&mut authz, other);
    assert_eq!(other.classification(), admission.classification());
    assert_eq!(other.request().risk, RiskClass::High);

    let grant = approval_grant("controller-1", &target);
    assert!(matches!(
        authz.authorize(&admission, &grant, false),
        Err(AuthzError::ConfirmationRequired)
    ));
    let token = authz
        .authorize(&admission, &grant, true)
        .expect("la conferma esplicita sblocca l'azione sensibile");
    assert_eq!(token.risk(), RiskClass::High);
}

/// TB-21: una classe assente o non interpretabile vale come la più alta ed è
/// presentata come rischio non verificato.
#[test]
fn d8_tb_21_an_absent_class_is_high_and_unverified() {
    let target = session("session-1");
    let mut authz = Authorizer::new(low_policy());
    let admission = admit(
        &mut authz,
        draft(
            "request-1",
            &target,
            RequestKind::Approval,
            digest(),
            None,
            None,
        ),
    );
    assert_eq!(admission.classification().risk(), RiskClass::High);
    assert_eq!(admission.classification().basis(), RiskBasis::Absent);
    assert_eq!(admission.classification().reported(), None);
    assert!(admission.classification().requires_confirmation());
    assert_eq!(admission.request().risk, RiskClass::High);
    assert_eq!(admission.request().risk_basis, RiskBasis::Absent);
    assert_eq!(admission.request().reported_risk, None);

    let grant = approval_grant("controller-1", &target);
    assert!(matches!(
        authz.authorize(&admission, &grant, false),
        Err(AuthzError::ConfirmationRequired)
    ));
    let token = authz
        .authorize(&admission, &grant, true)
        .expect("la conferma esplicita sblocca la classe più alta");
    assert_eq!(token.risk(), RiskClass::High);

    // Una classe che il contratto non riconosce non può arrivare fino
    // all'hub: il decodificatore del contratto la rifiuta, quindi all'hub
    // resta soltanto la classe assente.
    assert!(serde_json::from_str::<RiskClass>("\"severe\"").is_err());
}

/// Nessun comando registrato senza un token corrispondente. Il tipo
/// `Authorization` non ha un costruttore pubblico e il dispatcher lo pretende
/// per firma; la prova copre il complemento a runtime.
#[test]
fn d8_no_command_is_registered_without_a_matching_authorization() {
    let target = session("sess.two");
    let auth = input_authorization(&target, "request-1");
    let mut commands = Commands::new();

    for submit in [
        reply_submit("cmd.one", "yes", "request-2", digest(), target.clone()),
        reply_submit(
            "cmd.one",
            "yes",
            "request-1",
            other_digest(),
            target.clone(),
        ),
        reply_submit("cmd.one", "yes", "request-1", digest(), session("sess.one")),
    ] {
        assert!(matches!(
            commands.receive(&auth, submit, 1_000),
            Err(DispatchError::AuthorizationMismatch)
        ));
    }
    assert!(
        commands.is_empty(),
        "nessuna registrazione senza un token corrispondente"
    );

    let accepted = commands
        .receive(
            &auth,
            reply_submit("cmd.one", "yes", "request-1", digest(), target),
            1_000,
        )
        .expect("il token corrispondente registra il comando");
    assert_eq!(accepted.receipt.state, CommandState::Accepted);
    assert_eq!(commands.len(), 1);
}
