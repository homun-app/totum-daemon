//! Prove d'integrazione D12 P6 (P6-02…P6-06): la finestra di pairing nel
//! processo residente, con il servizio, le due porte di rete e un controller
//! simulato in TCP.
//!
//! L'hub è un thread di prova che consuma i [`endpoint::Job`] e chiama lo
//! stesso `commit::run`/`commit::reconcile` del thread dell'hub residente; il
//! controller ripete in modo indipendente codici, etichette HKDF e MAC, così
//! un'etichetta cambiata rompe la prova. Le radici sono temporanee sotto
//! `target/` e non toccano il profilo reale; le porte sono effimere.

#![cfg(unix)]

#[path = "support/controller.rs"]
mod controller;

use std::io::BufReader;
use std::net::{Ipv4Addr, Ipv6Addr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;

use aes_gcm::aead::KeyInit;
use aes_gcm::aead::consts::U12;
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use pakery_crypto::Spake2PlusP256;
use pakery_spake2plus::Prover;
use serde_json::json;

use controller::{Entry, parse_qr, port_of};

use totum_contract::surface_a::{PairingPhase, PairingReason};
use totum_daemon::administration::{Administration, ControllerGrants};
use totum_daemon::channel::cert;
use totum_daemon::controller_registry::ControllerState;
use totum_daemon::identity;
use totum_daemon::journal::Journal;
use totum_daemon::pairing::ceremony::{self, PlatformRng};
use totum_daemon::pairing::{self, Record, State, TTL_MS};
use totum_daemon::pairing::{commit, endpoint};
use totum_daemon::platform::{self, SharedRoot};

type Suite = Spake2PlusP256;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/d12-p6-tests");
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

    fn root(&self) -> platform::VerifiedRoot {
        platform::prepare_root(&self.0).expect("radice verificata")
    }

    fn shared(&self) -> SharedRoot {
        let mut locked = platform::lock(self.root()).expect("lock");
        identity::initialize(&mut locked).expect("identità iniziale");
        locked.share()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Thread dell'hub di prova: esegue i lavori con lo stesso codice del
/// residente e risponde al thread della cerimonia.
fn start_hub(shared: SharedRoot) -> Sender<endpoint::Job> {
    let (sender, receiver) = mpsc::channel::<endpoint::Job>();
    thread::spawn(move || {
        let (mut journal, _startup) = Journal::open(shared.clone()).expect("journal dell'hub");
        while let Ok(job) = receiver.recv() {
            match job {
                endpoint::Job::Commit {
                    mut record,
                    session,
                    description,
                    grants,
                    reply,
                } => {
                    let outcome = commit::run(
                        &shared,
                        &mut record,
                        now_ms(),
                        &session,
                        &description,
                        &grants,
                        &mut journal,
                        None,
                    )
                    .map(|committed| (committed, (*record).clone()))
                    .map_err(|error| endpoint::JobFailure::of(&error));
                    let _ = reply.send(outcome);
                }
                endpoint::Job::Reconcile { mut record, reply } => {
                    let outcome =
                        commit::reconcile(&shared, &mut record, now_ms(), &mut journal, None)
                            .map_err(|error| endpoint::JobFailure::of(&error))
                            .and_then(|committed| {
                                committed
                                    .map(|committed| (committed, (*record).clone()))
                                    .ok_or_else(|| "il record non è in commit".to_owned().into())
                            });
                    let _ = reply.send(outcome);
                }
            }
        }
    });
    sender
}

fn address_port(address: &str) -> u16 {
    controller::port_of(address)
}

fn assert_canonical_address(address: &str) {
    let (host, port) = if let Some(rest) = address.strip_prefix('[') {
        let (host, port) = rest.split_once("]:").expect("IPv6 fra parentesi");
        host.parse::<Ipv6Addr>().expect("IPv6 valido");
        (host, port)
    } else {
        let (host, port) = address.split_once(':').expect("host:porta");
        host.parse::<Ipv4Addr>().expect("IPv4 valido");
        (host, port)
    };
    assert!(!host.is_empty());
    let port: u16 = port.parse().expect("porta numerica");
    assert!(
        (1024..=65535).contains(&port),
        "porta fuori intervallo: {port}"
    );
}

fn wait_until(
    service: &endpoint::Service,
    predicate: impl Fn(&endpoint::StatusView) -> bool,
) -> endpoint::StatusView {
    let started = std::time::Instant::now();
    loop {
        let view = service.status();
        if predicate(&view) {
            return view;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "la finestra non ha raggiunto lo stato atteso: {view:?}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn wait_phase(service: &endpoint::Service, phase: PairingPhase) -> endpoint::StatusView {
    wait_until(service, |view| view.phase == phase)
}

fn wait_pending(service: &endpoint::Service) -> totum_contract::surface_a::PairingPending {
    wait_until(service, |view| view.pending.is_some())
        .pending
        .expect("controller in attesa")
}

/// Attende che il record persistito raggiunga lo stato atteso: la fase della
/// finestra può cambiare un istante prima della scrittura su disco.
fn wait_record_state(scratch: &Scratch, expected: State) -> Record {
    let started = std::time::Instant::now();
    loop {
        if let Some(record) = pairing::load(&scratch.root()).expect("record")
            && record.state() == expected
        {
            return record;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "il record non ha raggiunto {expected:?}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_qr_satisfies_the_client_rules_and_parses_back() {
    let scratch = Scratch::new();
    let shared = scratch.shared();
    let jobs = start_hub(shared.clone());
    let service = Arc::new(endpoint::Service::new(shared, jobs, None));
    let opened = service.open(now_ms()).expect("finestra aperta");

    assert_eq!(service.status().phase, PairingPhase::Listening);
    assert_eq!(
        service.status().pairing_id.as_deref(),
        Some(opened.pairing_id.as_str())
    );

    let qr = parse_qr(&opened.qr);
    assert_eq!(qr.pairing_id, opened.pairing_id);
    assert!(
        controller::is_lower_hex(&qr.pairing_id, 32),
        "id: {}",
        qr.pairing_id
    );
    assert!(controller::is_lower_hex(&qr.long_code, 64), "codice lungo");
    assert!(controller::is_lower_hex(&qr.salt, 32), "sale");
    assert!(controller::is_lower_hex(&qr.pin, 64), "pin");
    assert_eq!(qr.exp, opened.expires_at_ms);
    let now = now_ms();
    assert!(qr.exp > now, "la scadenza è futura");
    assert!(qr.exp <= now + TTL_MS + 1_000, "la scadenza è entro 120 s");
    assert!(!qr.name.is_empty() && qr.name.chars().count() <= 64);
    assert!(
        !qr.name.chars().any(char::is_control),
        "nome: {:?}",
        qr.name
    );
    assert!(!qr.addresses.is_empty());
    for address in &qr.addresses {
        assert_canonical_address(address);
    }

    let certificate = cert::load_or_create(&scratch.root()).expect("certificato");
    assert_eq!(
        qr.pin,
        controller::hex(&certificate.sha256()),
        "il pin è l'impronta del certificato"
    );

    assert_eq!(opened.short_code.len(), 6);
    assert!(opened.short_code.bytes().all(|byte| byte.is_ascii_digit()));
    // AD-070: lo stato dichiara la stessa finestra che l'apertura ha consegnato.
    let status = service.status();
    assert_eq!(
        status.pairing_id.as_deref(),
        Some(opened.pairing_id.as_str())
    );
    assert_eq!(status.expires_at_ms, Some(opened.expires_at_ms));
    assert_eq!(
        controller::short_code_of(&controller::decode_hex(&qr.long_code)),
        opened.short_code,
        "il codice breve deriva dal codice lungo"
    );

    // Due porte distinte: la porta QR e quella manuale non coincidono.
    assert_ne!(port_of(&qr.addresses[0]), address_port(&opened.manual[0]));
}

#[test]
fn opening_follows_the_phase_rules_and_expires_without_a_controller() {
    let scratch = Scratch::new();
    let shared = scratch.shared();
    let jobs = start_hub(shared.clone());
    let service = Arc::new(endpoint::Service::new(shared.clone(), jobs, None));

    let unattached = Arc::new(endpoint::Service::unattached(shared));
    assert_eq!(
        unattached.open(now_ms()).unwrap_err().reason,
        PairingReason::Unavailable
    );

    // Finestra breve: la scadenza arriva in circa mezzo secondo.
    let shortened = now_ms() - TTL_MS + 600;
    let opened = service.open(shortened).expect("finestra breve");
    assert_eq!(service.status().phase, PairingPhase::Listening);
    assert_eq!(
        service.status().pairing_id.as_deref(),
        Some(opened.pairing_id.as_str())
    );
    assert!(service.status().is_active());
    assert!(!endpoint::StatusView::inactive().is_active());

    let expired = wait_phase(&service, PairingPhase::Expired);
    assert_eq!(expired.reason, Some(PairingReason::Expired));
    assert_eq!(
        pairing::load(&scratch.root())
            .expect("record")
            .expect("record presente")
            .state(),
        State::Expired
    );
}

#[test]
fn a_leftover_record_without_a_live_window_does_not_block_the_next_window() {
    let scratch = Scratch::new();
    let shared = scratch.shared();
    let jobs = start_hub(shared.clone());
    let service = Arc::new(endpoint::Service::new(shared, jobs, None));

    // Il record di una cerimonia fallita prima del commit resta aperto su
    // disco; nessuna finestra lo osserva più.
    let leftover = Record::start(now_ms()).expect("record residuo");
    pairing::save(&scratch.root(), &leftover).expect("record residuo persistito");

    let opened = service
        .open(now_ms())
        .expect("la finestra successiva si apre senza attendere la scadenza");
    assert_ne!(opened.pairing_id, leftover.pairing_id());
    let current = pairing::load(&scratch.root())
        .expect("record")
        .expect("record presente");
    assert_eq!(current.pairing_id(), opened.pairing_id);
    assert_eq!(current.state(), State::Open);
}

#[test]
fn concurrent_openings_leave_one_window_and_one_record() {
    let scratch = Scratch::new();
    let shared = scratch.shared();
    let jobs = start_hub(shared.clone());
    let service = Arc::new(endpoint::Service::new(shared, jobs, None));

    let (first, second) = thread::scope(|scope| {
        let first = scope.spawn(|| service.open(now_ms()));
        let second = scope.spawn(|| service.open(now_ms()));
        (
            first.join().expect("prima apertura"),
            second.join().expect("seconda apertura"),
        )
    });
    // AD-070: le aperture sono serializzate e la seconda ritrova la finestra
    // della prima — la stessa, non una seconda.
    let opened = match (first, second) {
        (Ok(first), Ok(second)) => {
            assert_eq!(first, second, "una sola finestra per entrambe");
            first
        }
        other => panic!("attesa una sola finestra: {other:?}"),
    };

    assert_eq!(service.status().phase, PairingPhase::Listening);
    assert_eq!(
        service.status().pairing_id.as_deref(),
        Some(opened.pairing_id.as_str())
    );
    let current = pairing::load(&scratch.root())
        .expect("record")
        .expect("record presente");
    assert_eq!(
        current.pairing_id(),
        opened.pairing_id,
        "il record del perdente non deve sovrascrivere quello del vincente"
    );
    assert_eq!(current.state(), State::Open);
}

fn pair_on_the_qr_port(
    service: &Arc<endpoint::Service>,
    approve: bool,
) -> (controller::Side, Vec<String>) {
    let opened = service.open(now_ms()).expect("finestra");
    let qr = parse_qr(&opened.qr);
    let stream = TcpStream::connect(("127.0.0.1", port_of(&qr.addresses[0]))).expect("porta QR");
    let entry = Entry::from_qr(&qr);
    let handle = thread::spawn(move || controller::controller(stream, entry, approve));
    let pending = wait_pending(service);
    assert_eq!(pending.name, controller::CONTROLLER_NAME);
    assert!(controller::is_lower_hex(&pending.fingerprint, 16));
    assert_eq!(pending.code.len(), 8);
    let decision = service
        .confirm(&qr.pairing_id, approve.then_some(&ControllerGrants::none()))
        .expect("decisione consegnata");
    assert_eq!(decision.accepted, approve);
    let (side, received) = handle.join().expect("controller");
    assert_eq!(pending.code, side.code);
    assert_eq!(pending.fingerprint, side.fingerprint);
    for line in &received {
        assert!(!line.contains("longCode"), "codice lungo sul filo: {line}");
        assert!(
            !line.contains(&qr.long_code),
            "codice lungo sul filo: {line}"
        );
    }
    (side, received)
}

#[test]
fn a_controller_on_the_qr_port_pairs_and_verifies_the_commit() {
    let scratch = Scratch::new();
    let shared = scratch.shared();
    let jobs = start_hub(shared.clone());
    let service = Arc::new(endpoint::Service::new(shared.clone(), jobs, None));

    let (side, _received) = pair_on_the_qr_port(&service, true);
    let confirmed = wait_phase(&service, PairingPhase::Confirmed);
    assert_eq!(
        confirmed.pairing_id.as_deref(),
        Some(side.pairing_id.as_str())
    );
    assert!(confirmed.pending.is_none());

    let record = pairing::load(&scratch.root())
        .expect("record")
        .expect("record presente");
    assert_eq!(record.state(), State::Confirmed);
    assert_eq!(
        record.outcome().map(|outcome| outcome.nonce.clone()),
        Some(side.nonce)
    );
    assert_eq!(
        record.outcome().map(|outcome| outcome.mac.clone()),
        Some(side.mac)
    );

    let registry = Administration::open(&shared)
        .expect("amministrazione")
        .registry()
        .expect("registro");
    assert_eq!(registry.controllers().len(), 1);
    let entry = &registry.controllers()[0];
    assert_eq!(entry.name, controller::CONTROLLER_NAME);
    // AD-070: la voce nasce in attesa del primo contatto del telefono.
    assert_eq!(entry.state, ControllerState::Pending);
    assert!(entry.first_contact.is_none());
    assert_eq!(entry.grants, ControllerGrants::none());
    assert!(entry.public_key.is_some(), "la chiave è nel registro");
}

#[test]
fn the_manual_port_sends_a_window_without_codes_then_pairs() {
    let scratch = Scratch::new();
    let shared = scratch.shared();
    let jobs = start_hub(shared.clone());
    let service = Arc::new(endpoint::Service::new(shared.clone(), jobs, None));

    let opened = service.open(now_ms()).expect("finestra");
    let stream =
        TcpStream::connect(("127.0.0.1", address_port(&opened.manual[0]))).expect("porta manuale");
    let entry = Entry::Manual {
        short_code: opened.short_code.clone(),
    };
    let handle = thread::spawn(move || controller::controller(stream, entry, true));
    let pending = wait_pending(&service);
    assert_eq!(pending.name, controller::CONTROLLER_NAME);
    let decision = service
        .confirm(&opened.pairing_id, Some(&ControllerGrants::none()))
        .expect("decisione");
    assert!(decision.accepted);
    let (side, received) = handle.join().expect("controller");
    assert_eq!(pending.code, side.code);

    assert!(received[0].contains("\"kind\":\"window\""));
    assert!(!received[0].contains("longCode"));
    assert!(!received[0].contains("shortCode"));

    wait_phase(&service, PairingPhase::Confirmed);
    let registry = Administration::open(&shared)
        .expect("amministrazione")
        .registry()
        .expect("registro");
    assert_eq!(registry.controllers().len(), 1);
    assert_eq!(registry.controllers()[0].grants, ControllerGrants::none());
}

/// AD-070: una seconda apertura di una finestra in ascolto restituisce la
/// stessa finestra — stesso QR e stesso codice breve —; `cancel` la chiude e
/// l'apertura successiva è una finestra nuova, il cui codice breve è un altro.
#[test]
fn an_open_window_is_resumed_by_the_next_open_and_cancel_opens_a_new_one() {
    let scratch = Scratch::new();
    let shared = scratch.shared();
    let jobs = start_hub(shared.clone());
    let service = Arc::new(endpoint::Service::new(shared.clone(), jobs, None));

    let first = service.open(now_ms()).expect("finestra");
    let again = service.open(now_ms()).expect("la stessa finestra");
    assert_eq!(again, first, "chi la chiede la riprende");
    assert_eq!(
        service.status().reason,
        None,
        "una finestra ripresa non è conclusa"
    );

    let cancelled = service.cancel(now_ms());
    assert_eq!(cancelled.phase, PairingPhase::Cancelled);
    assert_eq!(cancelled.reason, Some(PairingReason::Cancelled));
    let record = wait_record_state(&scratch, State::Cancelled);

    let second = service.open(now_ms()).expect("finestra nuova");
    assert_ne!(second.pairing_id, first.pairing_id);
    assert_ne!(second.qr, first.qr);
    assert_eq!(record.state(), State::Cancelled);
    assert_eq!(service.status().phase, PairingPhase::Listening);
    // Il codice breve è quello del record nuovo: la finestra mostrata è
    // quella aperta.
    let record = pairing::load(&scratch.root())
        .expect("record")
        .expect("record");
    assert_eq!(record.pairing_id(), second.pairing_id);
    assert_eq!(
        controller::short_code_of(&controller::decode_hex(&parse_qr(&second.qr).long_code)),
        second.short_code
    );
    // Annullare la finestra nuova la chiude; annullare una finestra conclusa
    // non cambia nulla.
    assert_eq!(service.cancel(now_ms()).phase, PairingPhase::Cancelled);
    let again = service.cancel(now_ms());
    assert_eq!(again.phase, PairingPhase::Cancelled);
    assert_eq!(again.reason, Some(PairingReason::Cancelled));
}

#[test]
fn five_wrong_attempts_cancel_the_window() {
    let scratch = Scratch::new();
    let shared = scratch.shared();
    let jobs = start_hub(shared.clone());
    let service = Arc::new(endpoint::Service::new(shared.clone(), jobs, None));

    let opened = service.open(now_ms()).expect("finestra");
    let qr = parse_qr(&opened.qr);
    let stream = TcpStream::connect(("127.0.0.1", port_of(&qr.addresses[0]))).expect("porta QR");
    let mut writer = stream.try_clone().expect("clone");
    let mut reader = BufReader::new(stream);
    let mut received = Vec::new();
    for attempt in 1..=pairing::MAX_ATTEMPTS {
        controller::send_message(
            &mut writer,
            json!({"schemaVersion": 1, "kind": "share", "code": "long", "shareP": "00"}),
        );
        let refused = controller::read_message(&mut reader, &mut received);
        assert_eq!(refused["kind"], "refused");
        assert_eq!(refused["attempts"], attempt);
        assert_eq!(refused["maxAttempts"], pairing::MAX_ATTEMPTS);
    }
    let cancelled = controller::read_message(&mut reader, &mut received);
    assert_eq!(cancelled["kind"], "cancelled");
    assert_eq!(cancelled["reason"], "attempts");

    let view = wait_phase(&service, PairingPhase::Cancelled);
    assert_eq!(view.reason, Some(PairingReason::Attempts));
    let record = pairing::load(&scratch.root())
        .expect("record")
        .expect("record presente");
    assert_eq!(record.state(), State::Cancelled);
    assert_eq!(record.attempts(), pairing::MAX_ATTEMPTS);
    let registry = Administration::open(&shared)
        .expect("amministrazione")
        .registry()
        .expect("registro");
    assert!(registry.controllers().is_empty());
}

#[test]
fn a_local_refusal_leaves_no_association() {
    let scratch = Scratch::new();
    let shared = scratch.shared();
    let jobs = start_hub(shared.clone());
    let service = Arc::new(endpoint::Service::new(shared.clone(), jobs, None));

    let (side, _received) = pair_on_the_qr_port(&service, false);
    assert!(side.mac.is_empty());
    let view = wait_phase(&service, PairingPhase::Cancelled);
    assert_eq!(view.reason, Some(PairingReason::LocalConfirmation));
    let record = pairing::load(&scratch.root())
        .expect("record")
        .expect("record presente");
    assert_eq!(record.state(), State::Cancelled);
    let registry = Administration::open(&shared)
        .expect("amministrazione")
        .registry()
        .expect("registro");
    assert!(registry.controllers().is_empty());
}

#[test]
fn a_dropped_connection_cancels_with_link_lost() {
    let scratch = Scratch::new();
    let shared = scratch.shared();
    let jobs = start_hub(shared.clone());
    let service = Arc::new(endpoint::Service::new(shared.clone(), jobs, None));

    let opened = service.open(now_ms()).expect("finestra");
    let qr = parse_qr(&opened.qr);
    let stream = TcpStream::connect(("127.0.0.1", port_of(&qr.addresses[0]))).expect("porta QR");
    drop(stream);

    let view = wait_phase(&service, PairingPhase::Cancelled);
    assert_eq!(view.reason, Some(PairingReason::LinkLost));
    let record = wait_record_state(&scratch, State::Cancelled);
    assert_eq!(record.state(), State::Cancelled);
}

#[test]
fn confirm_checks_the_window_and_the_identifier() {
    let scratch = Scratch::new();
    let shared = scratch.shared();
    let jobs = start_hub(shared.clone());
    let service = Arc::new(endpoint::Service::new(shared.clone(), jobs, None));

    assert_eq!(
        service
            .confirm(&"00".repeat(16), Some(&ControllerGrants::none()))
            .unwrap_err()
            .reason,
        PairingReason::NoWindow
    );

    let opened = service.open(now_ms()).expect("finestra");
    assert_eq!(
        service
            .confirm(&opened.pairing_id, Some(&ControllerGrants::none()))
            .unwrap_err()
            .reason,
        PairingReason::WrongPhase
    );

    let qr = parse_qr(&opened.qr);
    let stream = TcpStream::connect(("127.0.0.1", port_of(&qr.addresses[0]))).expect("porta QR");
    let entry = Entry::from_qr(&qr);
    let handle = thread::spawn(move || controller::controller(stream, entry, true));
    wait_pending(&service);

    assert_eq!(
        service
            .confirm(&"11".repeat(16), Some(&ControllerGrants::none()))
            .unwrap_err()
            .reason,
        PairingReason::PairingMismatch
    );
    let decision = service
        .confirm(&opened.pairing_id, Some(&ControllerGrants::none()))
        .expect("decisione corretta");
    assert!(decision.accepted);
    assert_eq!(
        service
            .confirm(&opened.pairing_id, Some(&ControllerGrants::none()))
            .unwrap_err()
            .reason,
        PairingReason::WrongPhase,
        "la decisione è già stata consegnata"
    );
    handle.join().expect("controller");
    wait_phase(&service, PairingPhase::Confirmed);
}

#[test]
fn a_root_pending_commit_is_reconciled_before_a_new_window() {
    let scratch = Scratch::new();
    let shared = scratch.shared();
    let jobs = start_hub(shared.clone());
    let service = Arc::new(endpoint::Service::new(shared.clone(), jobs, None));

    // Una finestra precedente guidata fino all'intento di commit, poi
    // rimasta `committing`: la riapertura la riconcilia in avanti.
    let mut record = Record::start(now_ms()).expect("apertura");
    let codes = ceremony::codes(&record).expect("codici");
    let password = ceremony::password_scalars(codes.long(), record.salt()).expect("password");
    let mut rng = PlatformRng::new().expect("entropia");
    let (share_p, prover) = Prover::<Suite>::start(
        &password.w0,
        &password.w1,
        &ceremony::context(record.pairing_id()),
        b"totum-controller",
        b"totum-hub",
        &mut rng,
    )
    .expect("apertura del prover");
    let (response, waiting) = ceremony::start(
        &mut record,
        now_ms() + 1,
        ceremony::CodeChoice::Long,
        &share_p,
    )
    .expect("verifier");
    let output = prover
        .finish(&response.share_v, &response.confirm_v)
        .expect("conferma");
    let session = waiting.finish(&output.confirm_p).expect("sessione");
    let controller_public_key = controller::public_key(4);
    let context = ceremony::context(record.pairing_id());
    let cipher =
        Aes256Gcm::new_from_slice(&aead_key(output.session_key.as_bytes())).expect("chiave");
    let sealed = cipher
        .encrypt(
            &Nonce::<U12>::from([0x43; 12]),
            Payload {
                msg: json!({
                    "schemaVersion": 1,
                    "name": "Tablet",
                    "publicKey": controller::hex(&controller_public_key),
                    "recoveryNonce": "a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7",
                })
                .to_string()
                .as_bytes(),
                aad: &context,
            },
        )
        .expect("payload");
    let mut message = vec![0x43; 12];
    message.extend_from_slice(&sealed);
    let description = session.open(&message).expect("descrizione");
    let mut id = [0u8; pairing::PAIRING_ID_BYTES];
    platform::random_bytes(&mut id).expect("id");
    record
        .propose(now_ms() + 2, description.proposal(id))
        .expect("proposta");
    commit::prepare(
        &mut record,
        now_ms() + 3,
        &session,
        &description,
        &ControllerGrants::none(),
    )
    .expect("esito");
    assert_eq!(record.state(), State::Committing);
    pairing::save(&scratch.root(), &record).expect("intento persistito");

    let opened = service.open(now_ms()).expect("nuova finestra");
    assert_ne!(opened.pairing_id, record.pairing_id());
    // La riconciliazione avviene prima di aprire la nuova finestra; il nuovo
    // record aperto sostituisce poi quello terminale, come per ogni riapertura.
    let current = pairing::load(&scratch.root())
        .expect("record")
        .expect("record presente");
    assert_eq!(current.state(), State::Open);
    assert_eq!(current.pairing_id(), opened.pairing_id);
    let registry = Administration::open(&shared)
        .expect("amministrazione")
        .registry()
        .expect("registro");
    assert_eq!(registry.controllers().len(), 1);
    assert_eq!(registry.controllers()[0].name, "Tablet");
    assert_eq!(registry.controllers()[0].grants, ControllerGrants::none());
    // AD-070: al massimo una voce in attesa, mai attiva.
    assert_eq!(registry.controllers()[0].state, ControllerState::Pending);
}

fn aead_key(session_key: &[u8]) -> [u8; 32] {
    use hkdf::Hkdf;
    use sha2::Sha256;
    let hkdf = Hkdf::<Sha256>::new(None, session_key);
    let mut key = [0u8; 32];
    hkdf.expand(b"totum-e2/v1/pairing-channel/aead-key", &mut key)
        .expect("HKDF del canale");
    key
}
