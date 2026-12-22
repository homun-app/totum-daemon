//! Prova end-to-end del ciclo di vita del pairing (AD-070, AD-071, AD-072): i
//! passi reali del proprietario con l'applicazione installata, rifatti contro
//! il binario vero con un telefono simulato che tiene una chiave fissa.
//!
//! Ogni prova avvia `totum-daemon` con una HOME temporanea, gli apre una
//! finestra dal canale amministrativo, fa la cerimonia al telefono sulla porta
//! del QR, conferma dal canale — come fa il foglio di pairing —, e poi il
//! telefono si presenta al canale TLS con la stessa chiave. I scenari:
//!
//! - (a) pairing completo e primo contatto → `active`, coi grant della
//!   conferma, e l'elenco delle sessioni sullo stream;
//! - (b) commit sull'hub senza che il telefono riceva l'esito, riavvio del
//!   daemon, riconciliazione di un record `committing` → al massimo `pending`;
//!   un pairing nuovo con la stessa chiave revoca la `pending` nel journal e
//!   nel log e la voce nuova è `active` al primo contatto;
//! - (c) revoca di una `active` e nuovo pairing con la stessa chiave → riesce;
//! - (d) la chiave di una `active` → conflitto esplicito al telefono e al
//!   computer, nessun record bloccato, la finestra successiva si apre;
//! - (e) una finestra già aperta → la seconda richiesta ritrova la stessa, e
//!   `cancelPairing` apre una nuova;
//! - (f) una `pending` scaduta è pulita all'avvio e una che scade durante
//!   l'esecuzione è pulita dal giro periodico.
//!
//! Il codice lungo non attraversa mai la rete: sta soltanto nel QR. Nessun
//! processo tocca il profilo reale: la HOME è una directory temporanea, sotto
//! `/tmp` perché il socket amministrativo deve stare entro `sun_path`.

#![cfg(any(target_os = "macos", target_os = "linux"))]

#[path = "support/channel_loopback.rs"]
mod channel_loopback;
#[path = "support/controller.rs"]
mod controller;
#[path = "support/harness.rs"]
mod harness;
#[path = "support/phone.rs"]
mod phone;

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use aes_gcm::aead::KeyInit;
use aes_gcm::aead::consts::U12;
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use pakery_crypto::Spake2PlusP256;
use pakery_spake2plus::Prover;
use serde_json::json;
use sha2::{Digest, Sha256};
use totum_contract::surface_a::{
    CancelPairing, ControllerGrantsSet, ControllerList, ControllerRenamed, ControllerRevoked,
    ControllerViewState, ListControllers, OpenPairing, PairingConfirm, PairingOpened, PairingPhase,
    PairingReason, PairingStatus, PairingStatusReport, RenameController, RevokeController,
    SetControllerGrants,
};
use totum_contract::surface_b::{ControllerAction, RequestKind, ResyncReason, RiskClass};
use totum_contract::{
    ADMIN_SURFACE_VERSION, AdminMessage, ApiSurface, Body, Envelope, GrantSet, Message, MessageId,
    StatusReport, decode, encode,
};
use totum_daemon::channel::cert::HUB_CERT_FILE;
use totum_daemon::controller_registry::{CONTROLLERS_FILE, ControllerGrants, PENDING_TTL_MS};
use totum_daemon::pairing::ceremony;
use totum_daemon::pairing::{self, Record, State, commit, endpoint};
use totum_daemon::streaming::Destination;

use controller::Side;
use phone::{Client, PHONE_NAME, Phone};

const READY_TIMEOUT: Duration = Duration::from_secs(30);
// Ampia: sui runner condivisi della CI sei daemon partono in parallelo.
const PATIENCE: Duration = Duration::from_secs(90);
const POLL: Duration = Duration::from_millis(50);

static NEXT: AtomicU32 = AtomicU32::new(0);

// --- attrezzatura della prova -----------------------------------------------

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        // Radice corta: `sun_path` su macOS è di 103 byte.
        let base = Path::new("/tmp/totum-lifecycle");
        fs::create_dir_all(base).expect("directory base creabile");
        let base = base.canonicalize().expect("base canonica");
        let path = base.join(format!(
            "{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).expect("directory di prova creabile");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
            .expect("permessi della directory di prova");
        let scratch = Scratch { path };
        let state = scratch.state();
        fs::create_dir_all(&state).expect("radice creabile");
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700))
            .expect("permessi della radice");
        scratch
    }

    fn state(&self) -> PathBuf {
        #[cfg(target_os = "macos")]
        {
            self.path.join("Library/Application Support/Totum")
        }
        #[cfg(target_os = "linux")]
        {
            self.path.join("state/totum")
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    fn document(&self, name: &str) -> Vec<u8> {
        fs::read(self.state().join(name)).expect("documento letto")
    }

    /// Scrive un documento della radice con la protezione che `platform`
    /// pretenderà: il daemon non ripara file propri di altri.
    fn write_document(&self, name: &str, bytes: &[u8]) {
        let path = self.state().join(name);
        fs::write(&path, bytes).expect("documento scritto");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
            .expect("protezione del documento");
    }

    fn hub_pin(&self) -> [u8; 32] {
        Sha256::digest(self.document(HUB_CERT_FILE)).into()
    }

    fn totum(&self) -> Command {
        let mut command = Command::new(sibling_binary("totum"));
        environment(&mut command, &self.path);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut child = harness::spawn(
            self.totum()
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
        )
        .expect("totum avviato");
        let deadline = Instant::now() + PATIENCE;
        loop {
            if child.try_wait().expect("stato del figlio").is_some() {
                return child.wait_with_output().expect("uscita di totum");
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let output = child.wait_with_output().expect("uscita di totum");
                panic!(
                    "totum {args:?} non termina entro {PATIENCE:?}\nstdout:\n{}\nstderr:\n{}",
                    stdout(&output),
                    stderr(&output)
                );
            }
            thread::sleep(POLL);
        }
    }

    fn admin(&self, args: &[&str]) {
        let output = self.run(args);
        assert_eq!(code(&output), 0, "{args:?}: {}", stderr(&output));
    }

    /// Il primo avvio inizializza lo stato; poi l'adapter di riferimento in
    /// modalità `requests`, abilitato a daemon fermo, perché l'hub abbia
    /// sessioni da mostrare al telefono.
    fn prepare(&self) {
        let mut first = Daemon::spawn(self);
        first.wait_ready();
        first.stop();
        let program = self.file("adapter.sh");
        fs::write(
            &program,
            format!(
                "#!/bin/sh\nexec {} requests\n",
                quoted(&reference_adapter())
            ),
        )
        .expect("script scritto");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700))
            .expect("script eseguibile");
        let program = program.to_str().expect("percorso UTF-8");
        self.admin(&["agents", "--enable-adapter", program, "--confirm"]);
    }

    /// Il log del daemon, come testo.
    fn log(&self) -> String {
        fs::read_to_string(self.state().join("daemon.log")).unwrap_or_default()
    }

    /// Gli eventi `controllerChanged` del journal, dal più vecchio al più
    /// nuovo: legge a daemon fermo, sotto il lock della radice.
    fn changes(&self) -> Vec<serde_json::Value> {
        let journal = harness::open_journal(&self.state());
        let floor = journal.statistics().expect("statistiche").floor;
        let mut sequence = floor;
        let mut changes = Vec::new();
        loop {
            let page = journal.read_after(sequence, 16).expect("pagina");
            if page.is_empty() {
                break;
            }
            for event in &page {
                sequence = event.sequence;
                if let totum_daemon::streaming::Decoded::Event(stream_event) =
                    totum_daemon::streaming::decode(&event.payload).expect("evento")
                    && let Ok(document) =
                        serde_json::from_str::<serde_json::Value>(&stream_event.payload)
                    && document["kind"] == "controllerChanged"
                {
                    changes.push(document);
                }
            }
        }
        drop(journal);
        changes
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn environment(command: &mut Command, base: &Path) {
    command.env("HOME", base);
    #[cfg(target_os = "linux")]
    {
        command.env("XDG_STATE_HOME", base.join("state"));
        command.env("XDG_CONFIG_HOME", base.join("config"));
    }
}

fn sibling_binary(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_totum-daemon")).with_file_name(name);
    assert!(
        path.is_file(),
        "binario {} assente: esegui `cargo test --workspace` per compilarlo",
        path.display()
    );
    path
}

fn reference_adapter() -> PathBuf {
    sibling_binary("totum-reference-adapter")
}

fn quoted(path: &Path) -> String {
    let text = path.to_str().expect("percorso UTF-8");
    assert!(!text.contains('\''), "percorso senza apici: {text}");
    format!("'{text}'")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("uscita con codice")
}

struct Daemon {
    child: Child,
    stderr: PathBuf,
    /// La porta del canale TLS, quando `channel.json` lo accende.
    port: Option<u16>,
}

impl Daemon {
    fn spawn(scratch: &Scratch) -> Self {
        let stderr = scratch.file(&format!(
            "daemon-{}.err",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut command = Command::new(env!("CARGO_BIN_EXE_totum-daemon"));
        environment(&mut command, &scratch.path);
        let child = harness::spawn(
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::from(File::create(&stderr).expect("log"))),
        )
        .expect("daemon avviato");
        Daemon {
            child,
            stderr,
            port: None,
        }
    }

    fn stderr(&self) -> String {
        fs::read_to_string(&self.stderr).unwrap_or_default()
    }

    fn attempt_ready(&mut self) -> Wait {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let text = self.stderr();
            if let Some(marker) = text.find(" pronto:")
                && text[marker..].contains('\n')
            {
                return Wait::Ready;
            }
            if let Some(status) = self.child.try_wait().expect("stato del figlio") {
                return Wait::Exited(format!("{status}\n{text}"));
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!("daemon non pronto entro {READY_TIMEOUT:?}\nstderr:\n{text}");
            }
            thread::sleep(POLL);
        }
    }

    fn wait_ready(&mut self) {
        if let Wait::Exited(detail) = self.attempt_ready() {
            panic!("daemon terminato prima della prontezza: {detail}");
        }
    }

    /// Arresto ordinato dal canale, come fa l'applicazione.
    fn shutdown(mut self, admin: &Admin) {
        admin.shutdown();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if self.child.try_wait().expect("stato del figlio").is_some() {
                assert_eq!(
                    self.child.wait().expect("uscita").code(),
                    Some(0),
                    "l'arresto ordinato esce con 0:\n{}",
                    self.stderr()
                );
                return;
            }
            assert!(Instant::now() < deadline, "daemon non si è fermato");
            thread::sleep(POLL);
        }
    }

    fn stop(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

enum Wait {
    Ready,
    Exited(String),
}

/// Porta effimera scelta dal sistema, come farà il bind del daemon.
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("porta effimera");
    listener.local_addr().expect("indirizzo").port()
}

fn channel_document(port: u16) -> Vec<u8> {
    format!("{{\"schemaVersion\":1,\"enabled\":true,\"port\":{port}}}\n").into_bytes()
}

/// Avvia il daemon con `channel.json` acceso, riprovando con una porta nuova
/// se un'altra istanza l'ha occupata fra la scelta e il bind.
fn started(scratch: &Scratch) -> (Daemon, u16) {
    let mut last = String::new();
    for _ in 0..5 {
        let port = free_port();
        scratch.write_document("channel.json", &channel_document(port));
        let mut daemon = Daemon::spawn(scratch);
        match daemon.attempt_ready() {
            Wait::Ready => {
                daemon.port = Some(port);
                return (daemon, port);
            }
            Wait::Exited(detail) => {
                assert!(
                    detail.contains("non aperto"),
                    "avvio non riuscito:\n{detail}"
                );
                last = detail;
            }
        }
    }
    panic!("canale non aperto dopo cinque porte diverse:\n{last}");
}

// --- il canale amministrativo, come lo usa l'applicazione --------------------

struct Admin {
    socket: PathBuf,
}

impl Admin {
    fn new(scratch: &Scratch) -> Self {
        Self {
            socket: scratch.state().join("admin.sock"),
        }
    }

    /// Una richiesta della superficie A sul canale reale, con una connessione
    /// breve per ogni scambio; il rifiuto tipizzato è una risposta valida.
    fn ask(&self, id: &str, body: AdminMessage) -> AdminMessage {
        let request = Message {
            envelope: Envelope::new(
                ApiSurface::Admin,
                ADMIN_SURFACE_VERSION,
                MessageId::new(id).expect("identificatore valido"),
                body.message_type(),
            ),
            body: Body::Admin(body),
        };
        let text = encode(&request).expect("richiesta codificabile");
        let mut stream = UnixStream::connect(&self.socket).expect("connessione ad admin.sock");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("scadenza di lettura");
        let mut frame = (text.len() as u32).to_be_bytes().to_vec();
        frame.extend_from_slice(text.as_bytes());
        stream.write_all(&frame).expect("richiesta scritta");
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).expect("intestazione");
        let mut document = vec![0u8; u32::from_be_bytes(header) as usize];
        stream.read_exact(&mut document).expect("corpo");
        let response = decode(&document).expect("risposta decodificabile");
        assert_eq!(
            response
                .envelope
                .correlation_id
                .as_ref()
                .map(|id| id.as_str()),
            Some(id)
        );
        match response.body {
            Body::Admin(body) => body,
            other => panic!("risposta non amministrativa: {other:?}"),
        }
    }

    fn open(&self) -> Result<PairingOpened, (PairingReason, String)> {
        match self.ask("open", AdminMessage::OpenPairing(OpenPairing {})) {
            AdminMessage::PairingOpened(opened) => Ok(opened),
            AdminMessage::PairingError(error) => Err((error.code, error.detail)),
            other => panic!("attesa pairingOpened, trovato {other:?}"),
        }
    }

    fn status(&self) -> PairingStatusReport {
        match self.ask("status", AdminMessage::PairingStatus(PairingStatus {})) {
            AdminMessage::PairingStatusReport(report) => report,
            other => panic!("attesa pairingStatusReport, trovato {other:?}"),
        }
    }

    fn cancel(&self) -> PairingStatusReport {
        match self.ask("cancel", AdminMessage::CancelPairing(CancelPairing {})) {
            AdminMessage::PairingStatusReport(report) => report,
            other => panic!("attesa pairingStatusReport, trovato {other:?}"),
        }
    }

    /// La conferma del foglio di pairing, coi grant scelti.
    fn confirm(&self, pairing_id: &str, grants: &GrantSet) {
        match self.ask(
            "confirm",
            AdminMessage::PairingConfirm(PairingConfirm {
                pairing_id: pairing_id.to_owned(),
                accepted: true,
                grants: Some(grants.clone()),
            }),
        ) {
            AdminMessage::PairingDecision(decision) => assert!(decision.accepted),
            other => panic!("attesa pairingDecision, trovato {other:?}"),
        }
    }

    fn list(&self) -> ControllerList {
        match self.ask("list", AdminMessage::ListControllers(ListControllers {})) {
            AdminMessage::ControllerList(list) => list,
            other => panic!("attesa controllerList, trovato {other:?}"),
        }
    }

    /// La voce del telefono nell'elenco, se c'è.
    fn phone(&self, phone: &Phone) -> Option<totum_contract::surface_a::ControllerView> {
        self.list().controllers.into_iter().find(|controller| {
            controller.fingerprint.as_deref() == Some(phone.fingerprint().as_str())
        })
    }

    fn revoke(&self, controller_id: &str) -> ControllerRevoked {
        match self.ask(
            "revoke",
            AdminMessage::RevokeController(RevokeController {
                controller_id: controller_id.to_owned(),
            }),
        ) {
            AdminMessage::ControllerRevoked(revoked) => revoked,
            other => panic!("attesa controllerRevoked, trovato {other:?}"),
        }
    }

    fn set_grants(
        &self,
        controller_id: &str,
        grants: &GrantSet,
        confirmed: bool,
    ) -> Result<ControllerGrantsSet, totum_contract::surface_a::ControllerError> {
        match self.ask(
            "grants",
            AdminMessage::SetControllerGrants(SetControllerGrants {
                controller_id: controller_id.to_owned(),
                grants: grants.clone(),
                confirmed,
            }),
        ) {
            AdminMessage::ControllerGrantsSet(applied) => Ok(applied),
            AdminMessage::ControllerError(error) => Err(error),
            other => panic!("attesa controllerGrantsSet, trovato {other:?}"),
        }
    }

    fn rename(&self, controller_id: &str, name: &str) -> ControllerRenamed {
        match self.ask(
            "rename",
            AdminMessage::RenameController(RenameController {
                controller_id: controller_id.to_owned(),
                name: name.to_owned(),
            }),
        ) {
            AdminMessage::ControllerRenamed(renamed) => renamed,
            other => panic!("attesa controllerRenamed, trovato {other:?}"),
        }
    }

    fn report(&self) -> StatusReport {
        match self.ask(
            "report",
            AdminMessage::GetStatus(totum_contract::GetStatus {}),
        ) {
            AdminMessage::StatusReport(report) => report,
            other => panic!("attesa statusReport, trovato {other:?}"),
        }
    }

    fn shutdown(&self) {
        match self.ask(
            "shutdown",
            AdminMessage::AdminShutdown(totum_contract::AdminShutdown {}),
        ) {
            AdminMessage::ShutdownAccepted(_) => {}
            other => panic!("attesa shutdownAccepted, trovato {other:?}"),
        }
    }
}

fn wait_until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if predicate() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{what} non è avvenuto entro {PATIENCE:?}"
        );
        thread::sleep(POLL);
    }
}

#[track_caller]
fn wait_phase(admin: &Admin, expected: PairingPhase) -> PairingStatusReport {
    let caller = std::panic::Location::caller();
    let deadline = Instant::now() + PATIENCE;
    loop {
        let report = admin.status();
        if report.phase == expected {
            return report;
        }
        assert!(
            Instant::now() < deadline,
            "fase {expected:?} non è avvenuta entro {PATIENCE:?} (attesa da {caller}); \
             ultimo rapporto: {report:?}"
        );
        thread::sleep(POLL);
    }
}

/// Attende una fase, ma fermandosi anche se la finestra finisce in un'altra
/// fase terminale: restituisce il rapporto.
fn wait_end(admin: &Admin) -> PairingStatusReport {
    let mut report = admin.status();
    wait_until("la conclusione della finestra", || {
        report = admin.status();
        !endpoint::StatusView::inactive().is_active() && report.phase != PairingPhase::Listening
            || matches!(
                report.phase,
                PairingPhase::Confirmed
                    | PairingPhase::Cancelled
                    | PairingPhase::Failed
                    | PairingPhase::Expired
            )
    });
    report
}

// --- i permessi del foglio di pairing ---------------------------------------

/// I grant predefiniti del foglio di pairing (AD-071): «See and answer my
/// agents» e l'interruttore delle sessioni acceso.
fn default_grants() -> GrantSet {
    GrantSet {
        max_class: RiskClass::High,
        destinations: vec!["hub".to_owned()],
        kinds: vec![RequestKind::Approval, RequestKind::Input],
        actions: vec![ControllerAction::StartSession],
    }
}

fn default_registry_grants() -> ControllerGrants {
    ControllerGrants {
        max_class: RiskClass::High,
        destinations: BTreeSet::from([Destination::hub()]),
        kinds: BTreeSet::from([RequestKind::Approval, RequestKind::Input]),
        actions: BTreeSet::from([ControllerAction::StartSession]),
    }
}

// --- i passi del proprietario --------------------------------------------------

/// Il telefono entra nella finestra dalla porta del QR, in un thread suo.
fn spawn_phone(
    qr: &controller::Qr,
    phone: &Phone,
    exit: controller::Exit,
) -> thread::JoinHandle<(Side, Vec<String>)> {
    let qr = qr.clone();
    let key = phone.spki;
    thread::spawn(move || {
        let stream =
            std::net::TcpStream::connect(("127.0.0.1", controller::port_of(&qr.addresses[0])))
                .expect("porta QR");
        controller::pair_with_key(
            stream,
            controller::Entry::from_qr(&qr),
            true,
            &key,
            PHONE_NAME,
            exit,
        )
    })
}

/// Apre una finestra, il telefono fa la cerimonia sulla porta del QR, il
/// foglio mostra nome e impronta, la conferma arriva dal canale coi grant.
#[track_caller]
fn pair(admin: &Admin, phone: &Phone, grants: &GrantSet) -> PairingOpened {
    let opened = admin.open().expect("finestra aperta");
    assert!(opened.qr.starts_with("totum://pair/1?"));
    let qr = controller::parse_qr(&opened.qr);
    assert_eq!(qr.pairing_id, opened.pairing_id);
    assert_eq!(
        controller::short_code_of(&controller::decode_hex(&qr.long_code)),
        opened.short_code,
        "il codice breve è quello della finestra aperta"
    );
    let handle = spawn_phone(&qr, phone, controller::Exit::Outcome);
    // Il foglio di pairing: nome e impronta del telefono che si associa.
    let pending = wait_phase(admin, PairingPhase::AwaitingConfirmation)
        .pending
        .expect("telefono in attesa");
    assert_eq!(pending.name, PHONE_NAME);
    assert_eq!(pending.fingerprint, phone.fingerprint());
    admin.confirm(&opened.pairing_id, grants);
    let (side, _received) = handle.join().expect("telefono");
    assert_eq!(pending.code, side.code, "stesso codice sui due schermi");
    assert!(
        side.cancelled.is_none(),
        "la cerimonia è riuscita: {:?}",
        side.cancelled
    );
    let report = wait_phase(admin, PairingPhase::Confirmed);
    assert_eq!(
        report.pairing_id.as_deref(),
        Some(opened.pairing_id.as_str())
    );
    opened
}

/// Il telefono si presenta al canale: il primo contatto, e il `welcome`.
fn contact(phone: &Phone, port: u16, scratch: &Scratch) -> (Client, serde_json::Value) {
    let mut client = phone.connect(port, scratch.hub_pin());
    let welcome = client.contact();
    (client, welcome)
}

fn wait_active(admin: &Admin, phone: &Phone) -> totum_contract::surface_a::ControllerView {
    wait_until("la voce attiva", || {
        admin
            .phone(phone)
            .is_some_and(|entry| entry.state == ControllerViewState::Active)
    });
    admin.phone(phone).expect("il telefono nell'elenco")
}

/// Porta un record nuovo fino a `committing` con la chiave del telefono e i
/// grant indicati, e lo salva: è ciò che resta su disco quando il daemon cade
/// fra l'intento e il registro.
fn committing_record(scratch: &Scratch, phone: &Phone, grants: &ControllerGrants) {
    use pakery_spake2plus::Spake2PlusCiphersuite;
    type Group = <Spake2PlusP256 as Spake2PlusCiphersuite>::Group;
    let now = now_ms();
    let mut record = Record::start(now).expect("apertura");
    let codes = ceremony::codes(&record).expect("codici");
    let password = ceremony::password_scalars(codes.long(), record.salt()).expect("password");
    let mut rng = ceremony::PlatformRng::new().expect("entropia");
    let context = ceremony::context(record.pairing_id());
    let (share_p, prover) = Prover::<Spake2PlusP256>::start(
        &password.w0,
        &password.w1,
        &context,
        b"totum-controller",
        b"totum-hub",
        &mut rng,
    )
    .expect("prover");
    let (response, waiting) =
        ceremony::start(&mut record, now + 1, ceremony::CodeChoice::Long, &share_p)
            .expect("verifier");
    let output = prover
        .finish(&response.share_v, &response.confirm_v)
        .expect("conferma");
    let session = waiting.finish(&output.confirm_p).expect("sessione");
    let cipher =
        Aes256Gcm::new_from_slice(&aead_key(output.session_key.as_bytes())).expect("chiave");
    let sealed = cipher
        .encrypt(
            &Nonce::<U12>::from([0x43; 12]),
            Payload {
                msg: json!({
                    "schemaVersion": 1,
                    "name": PHONE_NAME,
                    "publicKey": phone.public_key(),
                    "recoveryNonce": "a7".repeat(16),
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
    totum_daemon::platform::random_bytes(&mut id).expect("id");
    record
        .propose(now + 2, description.proposal(id))
        .expect("proposta");
    commit::prepare(&mut record, now + 3, &session, &description, grants).expect("esito");
    assert_eq!(record.state(), State::Committing);
    let _: Option<Group> = None;
    pairing::save(&platform_root(&scratch.state()), &record).expect("intento persistito");
}

// --- prove ---------------------------------------------------------------------

/// (a) Pairing completo e primo contatto: la voce nasce in attesa coi grant
/// della conferma, il telefono la attiva presentandosi al canale, riceve i
/// grant nel `welcome` e l'elenco delle sessioni sullo stream; i permessi e il
/// nome si cambiano a caldo; lo `statusReport` porta l'identificativo di build
/// del binario vero.
#[test]
fn a_full_pairing_and_the_first_contact_activate_the_phone() {
    let scratch = Scratch::new("a");
    scratch.prepare();
    let (daemon, port) = started(&scratch);
    let admin = Admin::new(&scratch);
    let phone = Phone::new();

    let report = admin.report();
    let expected = hex(&Sha256::digest(
        fs::read(env!("CARGO_BIN_EXE_totum-daemon")).expect("binario"),
    ));
    assert_eq!(
        report.build_id.as_deref(),
        Some(expected.as_str()),
        "AD-072: l'identificativo è l'impronta dell'eseguibile in esecuzione"
    );

    pair(&admin, &phone, &default_grants());
    // AD-070: dieci minuti per presentarsi al canale.
    assert_eq!(PENDING_TTL_MS, 10 * 60 * 1_000);
    let entry = admin.phone(&phone).expect("il telefono nell'elenco");
    assert_eq!(entry.state, ControllerViewState::Pending);
    assert!(
        entry
            .pending_expires_at_ms
            .is_some_and(|expires| expires > now_ms()),
        "la voce in attesa ha una scadenza futura"
    );
    assert!(entry.first_contact_ms.is_none());
    assert_eq!(entry.destinations, vec!["hub".to_owned()]);
    assert_eq!(entry.kinds.len(), 2);
    assert_eq!(entry.actions, vec![ControllerAction::StartSession]);
    assert_eq!(entry.name, PHONE_NAME);

    // Il telefono si presenta: la voce si attiva e riceve i grant.
    let (mut client, welcome) = contact(&phone, port, &scratch);
    assert_eq!(welcome["firstDelivery"], json!(true));
    assert_eq!(welcome["grants"]["destinations"][0]["kind"], "hub");
    assert_eq!(welcome["grants"]["kinds"], json!(["approval", "input"]));
    assert_eq!(welcome["grants"]["actions"], json!(["startSession"]));
    let entry = wait_active(&admin, &phone);
    assert!(entry.first_contact_ms.is_some());
    assert!(entry.pending_expires_at_ms.is_none());
    assert_eq!(entry.destinations, vec!["hub".to_owned()]);

    // (12) Con i grant predefiniti il telefono vede le sessioni dell'hub.
    client.open_stream();
    let view = client.wait_session_view();
    assert_eq!(
        view.session.product_id.as_str(),
        "reference",
        "la vista visibile è una sessione dell'adapter di riferimento"
    );

    // I permessi si cambiano a caldo, senza riavvio (AD-071): una riduzione
    // chiude lo stream con `grantsChanged` e il nuovo snapshot è vuoto.
    let id = entry.controller_id;
    let applied = admin
        .set_grants(&id, &GrantSet::none(), false)
        .expect("riduzione");
    assert!(applied.changed);
    assert_eq!(
        client.wait_resync(),
        ResyncReason::GrantsChanged,
        "l'hub ha chiuso lo stream del telefono"
    );
    let after = client.open_stream();
    assert!(
        after.is_empty(),
        "senza destinazioni nulla è visibile: {after:?}"
    );
    // Un ampliamento senza conferma è rifiutato e non scrive.
    let error = admin
        .set_grants(&id, &default_grants(), false)
        .expect_err("ampliamento senza conferma");
    assert_eq!(
        error.code,
        totum_contract::surface_a::ControllerErrorCode::ConfirmationRequired
    );
    assert_eq!(
        admin.phone(&phone).expect("telefono").destinations,
        Vec::<String>::new()
    );
    // Con la conferma l'hub applica i grant nuovi — lo stream vuoto si
    // chiude — e il telefono, riaperto, vede le sessioni.
    let applied = admin
        .set_grants(&id, &default_grants(), true)
        .expect("ampliamento confermato");
    assert!(applied.changed);
    assert_eq!(client.wait_resync(), ResyncReason::GrantsChanged);
    client.open_stream();
    client.wait_session_view();

    // Il nome si cambia a caldo (AD-071): quello dichiarato dal telefono
    // resta finché l'utente non lo cambia.
    let renamed = admin.rename(&id, "Il mio Pixel");
    assert!(renamed.changed);
    assert_eq!(admin.phone(&phone).expect("telefono").name, "Il mio Pixel");
    daemon.shutdown(&admin);
}

/// (b) Il commit è avvenuto sull'hub ma il telefono non ha ricevuto l'esito;
/// dopo il riavvio del daemon la voce è `pending`, mai `active`. Un record
/// `committing` trovato all'apertura della finestra successiva è riconciliato
/// in una `pending` che ha i grant del record — e sostituisce, revocandola,
/// la `pending` con la stessa chiave. Il pairing nuovo con la stessa chiave
/// revoca le voci in attesa — `revoked` nel journal e `controller.revoked` nel
/// log — e la voce nuova è `active` al primo contatto.
#[test]
fn b_a_commit_the_phone_never_saw_leaves_a_pending_entry_that_a_new_pairing_revokes() {
    let scratch = Scratch::new("b");
    scratch.prepare();
    let (daemon, _port) = started(&scratch);
    let admin = Admin::new(&scratch);
    let phone = Phone::new();

    // 1. La cerimonia arriva al payload e il telefono se ne va; l'utente
    //    conferma e l'hub scrive l'associazione, ma l'esito non raggiunge il
    //    telefono.
    let opened = admin.open().expect("finestra");
    let qr = controller::parse_qr(&opened.qr);
    let handle = spawn_phone(&qr, &phone, controller::Exit::AfterPayload);
    wait_phase(&admin, PairingPhase::AwaitingConfirmation);
    admin.confirm(&opened.pairing_id, &default_grants());
    let (side, _) = handle.join().expect("telefono");
    assert!(side.mac.is_empty(), "il telefono non ha l'esito");
    wait_until("la voce in attesa", || admin.phone(&phone).is_some());
    let first = admin.phone(&phone).expect("la voce");
    assert_eq!(first.state, ControllerViewState::Pending);
    assert!(first.first_contact_ms.is_none());
    wait_end(&admin);

    // 2. Il riavvio del daemon non cambia nulla: la voce resta in attesa.
    daemon.shutdown(&admin);
    let (daemon, _port) = started(&scratch);
    assert_eq!(
        admin.phone(&phone).expect("voce").state,
        ControllerViewState::Pending,
        "dopo il riavvio la voce non si è attivata da sola"
    );
    daemon.shutdown(&admin);

    // 3. Un record `committing` rimasto su disco — la caduta fra l'intento e
    //    il registro — con i grant scelti: all'apertura della finestra
    //    successiva è riconciliato in una voce in attesa, mai attiva, con
    //    quei grant; la voce in attesa con la stessa chiave è revocata.
    committing_record(&scratch, &phone, &default_registry_grants());
    assert_eq!(
        pairing::load(&platform_root(&scratch.state()))
            .expect("record")
            .expect("record")
            .state(),
        State::Committing
    );
    let (daemon, port) = started(&scratch);
    admin
        .open()
        .expect("la finestra dopo la riconciliazione si apre");
    let reconciled = admin.phone(&phone).expect("la voce riconciliata");
    assert_eq!(reconciled.state, ControllerViewState::Pending);
    assert_ne!(reconciled.controller_id, first.controller_id);
    assert_eq!(reconciled.destinations, vec!["hub".to_owned()]);
    assert_eq!(reconciled.actions, vec![ControllerAction::StartSession]);
    let old = admin
        .list()
        .controllers
        .into_iter()
        .find(|entry| entry.controller_id == first.controller_id)
        .expect("la voce di prima nello storico");
    assert_eq!(old.state, ControllerViewState::Revoked);
    admin.cancel();

    // 4. Il pairing nuovo con la stessa chiave: la voce in attesa è revocata
    //    nel journal e nel log, la voce nuova è attiva al primo contatto e il
    //    telefono vede le sessioni.
    pair(&admin, &phone, &default_grants());
    let fresh = admin.phone(&phone).expect("la voce nuova");
    assert_eq!(fresh.state, ControllerViewState::Pending);
    assert_ne!(fresh.controller_id, reconciled.controller_id);
    let (mut client, _welcome) = contact(&phone, port, &scratch);
    wait_active(&admin, &phone);
    client.open_stream();
    client.wait_session_view();
    daemon.shutdown(&admin);

    let registry = registry_value(&scratch);
    let states: Vec<&str> = registry["controllers"]
        .as_array()
        .expect("voci")
        .iter()
        .map(|entry| entry["state"].as_str().expect("stato"))
        .collect();
    assert_eq!(states.iter().filter(|state| **state == "active").count(), 1);
    assert_eq!(
        states.iter().filter(|state| **state == "revoked").count(),
        2
    );
    let changes = scratch.changes();
    let revoked: Vec<&str> = changes
        .iter()
        .filter(|change| change["change"] == "revoked")
        .filter_map(|change| change["controller"].as_str())
        .collect();
    assert_eq!(
        revoked,
        vec![
            first.controller_id.as_str(),
            reconciled.controller_id.as_str()
        ],
        "le due voci in attesa sono revocate: {changes:?}"
    );
    let paired: Vec<&str> = changes
        .iter()
        .filter(|change| change["change"] == "paired")
        .filter_map(|change| change["controller"].as_str())
        .collect();
    assert_eq!(
        paired,
        vec![
            first.controller_id.as_str(),
            reconciled.controller_id.as_str(),
            fresh.controller_id.as_str()
        ]
    );
    let log = scratch.log();
    assert_eq!(log.matches("controller.revoked").count(), 2, "{log}");
    assert!(
        log.contains(&format!("\"controller\":\"{}\"", first.controller_id))
            || log.contains(&first.controller_id),
        "il log nomina la voce revocata col suo identificativo: {log}"
    );
}

/// (c) Un telefono revocato rifà il pairing con la stessa chiave: la revoca
/// chiude la sua connessione con il solo `revoked`, la voce nuova è un'altra e
/// al primo contatto è `active`.
#[test]
fn c_a_revoked_phone_pairs_again_with_the_same_key() {
    let scratch = Scratch::new("c");
    scratch.prepare();
    let (daemon, port) = started(&scratch);
    let admin = Admin::new(&scratch);
    let phone = Phone::new();

    pair(&admin, &phone, &default_grants());
    let (mut client, _welcome) = contact(&phone, port, &scratch);
    let revoked_id = wait_active(&admin, &phone).controller_id;

    // La revoca chiude la connessione del telefono con il solo `revoked`.
    let revoked = admin.revoke(&revoked_id);
    assert!(revoked.changed);
    client.expect_revoked();

    // Il pairing nuovo con la stessa chiave riesce.
    pair(&admin, &phone, &default_grants());
    let pending = admin.phone(&phone).expect("la voce nuova");
    assert_ne!(pending.controller_id, revoked_id);
    assert_eq!(pending.state, ControllerViewState::Pending);
    let (mut client, welcome) = contact(&phone, port, &scratch);
    assert_eq!(
        welcome["firstDelivery"],
        json!(true),
        "una credenziale nuova"
    );
    wait_active(&admin, &phone);
    client.open_stream();
    client.wait_session_view();
    daemon.shutdown(&admin);
    let changes = scratch.changes();
    assert!(
        changes
            .iter()
            .any(|change| change["change"] == "revoked" && change["controller"] == revoked_id),
        "{changes:?}"
    );
}

/// (d) La chiave di una voce attiva è un conflitto esplicito: al telefono il
/// motivo `alreadyPaired`, al computer la voce in conflitto nel rapporto;
/// nessuna voce è inventata, nessun record resta bloccato e la finestra
/// successiva si apre — e dopo la revoca il telefono si associa.
#[test]
fn d_the_key_of_an_active_phone_is_a_conflict_that_names_the_phone() {
    let scratch = Scratch::new("d");
    scratch.prepare();
    let (daemon, port) = started(&scratch);
    let admin = Admin::new(&scratch);
    let phone = Phone::new();

    pair(&admin, &phone, &default_grants());
    let (client, _welcome) = contact(&phone, port, &scratch);
    let id = wait_active(&admin, &phone).controller_id;
    admin.rename(&id, "Pixel che c'è già");
    drop(client);

    // Lo stesso telefono prova ad associarsi di nuovo.
    let opened = admin.open().expect("finestra");
    let qr = controller::parse_qr(&opened.qr);
    let handle = spawn_phone(&qr, &phone, controller::Exit::Outcome);
    wait_phase(&admin, PairingPhase::AwaitingConfirmation);
    admin.confirm(&opened.pairing_id, &default_grants());
    let (side, _) = handle.join().expect("telefono");
    assert_eq!(
        side.cancelled.as_deref(),
        Some("alreadyPaired"),
        "il telefono sa che la sua chiave è già di una voce attiva"
    );
    let report = wait_end(&admin);
    assert_eq!(report.phase, PairingPhase::Failed);
    assert_eq!(report.reason, Some(PairingReason::AlreadyPaired));
    let conflict = report.conflict.expect("il conflitto nel rapporto");
    assert_eq!(conflict.controller_id, id);
    assert_eq!(conflict.name, "Pixel che c'è già");
    // Nessuna voce inventata, nessun record bloccato.
    let record = pairing::load(&platform_root(&scratch.state()))
        .expect("record")
        .expect("record");
    assert!(
        matches!(record.state(), State::Cancelled | State::Expired),
        "il record non resta in commit: {:?}",
        record.state()
    );
    assert_eq!(admin.list().controllers.len(), 1);

    // «Revoke and pair again»: la finestra successiva si apre, e dopo la
    // revoca il telefono si associa.
    let fresh = admin.open().expect("la finestra successiva si apre");
    assert_ne!(fresh.pairing_id, opened.pairing_id);
    admin.cancel();
    assert!(admin.revoke(&id).changed);
    pair(&admin, &phone, &default_grants());
    let (mut client, _welcome) = contact(&phone, port, &scratch);
    wait_active(&admin, &phone);
    client.open_stream();
    client.wait_session_view();
    daemon.shutdown(&admin);
}

/// (e) Una finestra già aperta non blocca mai: la seconda richiesta ritrova
/// la stessa finestra, il cui QR è davvero quello in ascolto; dopo un riavvio
/// del daemon il codice di prima non vale più; `cancelPairing` chiude e la
/// richiesta successiva apre una finestra nuova.
#[test]
fn e_an_open_window_is_resumed_or_replaced_and_never_blocks() {
    let scratch = Scratch::new("e");
    scratch.prepare();
    let (daemon, _port) = started(&scratch);
    let admin = Admin::new(&scratch);
    let phone = Phone::new();

    // Benvenuto e «Pair a phone» chiedono la stessa finestra.
    let first = admin.open().expect("finestra");
    let again = admin.open().expect("la stessa finestra");
    assert_eq!(again, first);
    let report = admin.status();
    assert_eq!(
        report.pairing_id.as_deref(),
        Some(first.pairing_id.as_str())
    );
    assert_eq!(report.expires_at_ms, Some(first.expires_at_ms));

    // Il QR mostrato è quello della finestra in ascolto: il telefono ci
    // completa la cerimonia.
    let qr = controller::parse_qr(&again.qr);
    let qr_port = controller::port_of(&qr.addresses[0]);
    let handle = spawn_phone(&qr, &phone, controller::Exit::Outcome);
    wait_phase(&admin, PairingPhase::AwaitingConfirmation);
    admin.confirm(&first.pairing_id, &default_grants());
    handle.join().expect("telefono");
    wait_phase(&admin, PairingPhase::Confirmed);

    // Dopo un riavvio del daemon la finestra di prima non c'è più: le sue
    // porte rifiutano e una richiesta nuova apre una finestra nuova.
    daemon.shutdown(&admin);
    let closed = std::net::TcpStream::connect(("127.0.0.1", qr_port));
    assert!(
        closed.is_err(),
        "le porte della finestra di prima sono chiuse"
    );
    let (daemon, _port) = started(&scratch);
    assert_eq!(admin.status().phase, PairingPhase::Inactive);
    let fresh = admin.open().expect("finestra nuova");
    assert_ne!(fresh.pairing_id, first.pairing_id);

    // `cancelPairing` la chiude e la richiesta successiva ne apre un'altra.
    let cancelled = admin.cancel();
    assert_eq!(cancelled.phase, PairingPhase::Cancelled);
    assert_eq!(cancelled.reason, Some(PairingReason::Cancelled));
    let next = admin.open().expect("finestra dopo l'annullamento");
    assert_ne!(next.pairing_id, fresh.pairing_id);
    admin.cancel();
    daemon.shutdown(&admin);
}

/// (f) Una `pending` scaduta è pulita all'avvio e una che scade durante
/// l'esecuzione è pulita dal giro periodico: entrambe `revoked` nel registro,
/// `revoked` nel journal e `controller.revoked` nel log; il telefono la cui
/// voce è scaduta riceve il solo `revoked`.
#[test]
fn f_pending_entries_expire_on_their_own() {
    let scratch = Scratch::new("f");
    scratch.prepare();
    let stale = Phone::new();
    let soon = Phone::new();
    let now = now_ms();
    let registry = format!(
        concat!(
            "{{\"schemaVersion\":5,\"grantRevision\":2,\"controllers\":[",
            "{{\"id\":\"{}\",\"name\":\"Vecchio\",\"state\":\"pending\",\"revision\":1,\"grants\":{},\"publicKey\":\"{}\",\"pendingExpiresAtMs\":{}}},",
            "{{\"id\":\"{}\",\"name\":\"Fresco\",\"state\":\"pending\",\"revision\":2,\"grants\":{},\"publicKey\":\"{}\",\"pendingExpiresAtMs\":{}}}",
            "]}}\n"
        ),
        "aa".repeat(16),
        registry_grants_json(),
        stale.public_key(),
        now.saturating_sub(1_000),
        "bb".repeat(16),
        registry_grants_json(),
        soon.public_key(),
        now + 20_000,
    );
    scratch.write_document(CONTROLLERS_FILE, registry.as_bytes());
    let (daemon, port) = started(&scratch);
    let admin = Admin::new(&scratch);

    // All'avvio la voce scaduta è revocata.
    wait_until("la voce scaduta revocata all'avvio", || {
        admin.list().controllers.iter().any(|entry| {
            entry.fingerprint.as_deref() == Some(stale.fingerprint().as_str())
                && entry.state == ControllerViewState::Revoked
        })
    });
    // L'altra è ancora in attesa: chi è in tempo resta in attesa.
    let state_of = |phone: &Phone| {
        admin
            .list()
            .controllers
            .into_iter()
            .find(|entry| entry.fingerprint.as_deref() == Some(phone.fingerprint().as_str()))
            .map(|entry| entry.state)
    };
    assert_eq!(state_of(&soon), Some(ControllerViewState::Pending));
    // Il telefono la cui voce è scaduta riceve il solo `revoked`.
    let mut client = stale.connect(port, scratch.hub_pin());
    client.expect_revoked();
    // Il giro periodico la revoca quando scade.
    wait_until("la voce scaduta durante l'esecuzione revocata", || {
        state_of(&soon) == Some(ControllerViewState::Revoked)
    });
    daemon.shutdown(&admin);

    let registry = registry_value(&scratch);
    for entry in registry["controllers"].as_array().expect("voci") {
        assert_eq!(entry["state"], "revoked", "{entry}");
        assert!(entry["pendingExpiresAtMs"].is_null());
    }
    assert_eq!(
        scratch
            .changes()
            .iter()
            .filter(|change| change["change"] == "revoked")
            .count(),
        2
    );
    let log = scratch.log();
    assert_eq!(log.matches("controller.revoked").count(), 2, "{log}");
}

// --- utilità --------------------------------------------------------------------

fn registry_value(scratch: &Scratch) -> serde_json::Value {
    serde_json::from_slice(&scratch.document(CONTROLLERS_FILE)).expect("registro JSON")
}

fn registry_grants_json() -> String {
    serde_json::to_string(&default_registry_grants()).expect("grant")
}

fn platform_root(state: &Path) -> totum_daemon::platform::VerifiedRoot {
    totum_daemon::platform::prepare_root(state).expect("radice verificata")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn aead_key(session_key: &[u8]) -> [u8; 32] {
    use hkdf::Hkdf;
    let hkdf = Hkdf::<Sha256>::new(None, session_key);
    let mut key = [0u8; 32];
    hkdf.expand(b"totum-e2/v1/pairing-channel/aead-key", &mut key)
        .expect("HKDF del canale");
    key
}
