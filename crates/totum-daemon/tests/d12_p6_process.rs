//! Prova d'accettazione D12 P6-08 sul binario reale: il daemon residente apre
//! la finestra di pairing su richiesta dell'amministrazione locale, un
//! controller Rust completa la cerimonia sulla porta del QR e il registro
//! contiene la voce senza grant. Il codice lungo non compare nei byte di rete.
//!
//! Richiede la build del workspace (`cargo test --workspace`). Radici
//! temporanee sotto `/tmp` perché il socket amministrativo deve stare entro il
//! limite di `sun_path`.

#![cfg(any(target_os = "macos", target_os = "linux"))]

#[path = "support/channel_loopback.rs"]
mod channel_loopback;
#[path = "support/controller.rs"]
mod controller;
#[path = "support/harness.rs"]
mod harness;

use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use controller::{CONTROLLER_NAME, Entry, parse_qr, port_of};

use totum_contract::surface_a::{
    OpenPairing, PairingConfirm, PairingOpened, PairingPhase, PairingStatus, PairingStatusReport,
};
use totum_contract::{
    ADMIN_SURFACE_VERSION, AdminMessage, ApiSurface, Body, Envelope, GrantSet, Message, MessageId,
    decode, encode,
};
use totum_daemon::administration::{Administration, ControllerGrants};
use totum_daemon::controller_registry::ControllerState;
use totum_daemon::platform;

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const PATIENCE: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(50);

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-p6");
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

    fn base(&self) -> &Path {
        &self.path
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

    /// Scrive un documento della radice con la protezione che `platform`
    /// pretenderà.
    fn write_document(&self, name: &str, bytes: &[u8]) {
        let path = self.state().join(name);
        fs::write(&path, bytes).expect("documento scritto");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
            .expect("protezione del documento");
    }
}

/// Porta effimera scelta dal sistema, come farà il bind del canale.
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("porta effimera");
    listener.local_addr().expect("indirizzo").port()
}

fn channel_document(port: u16) -> Vec<u8> {
    format!("{{\"schemaVersion\":1,\"enabled\":true,\"port\":{port}}}\n").into_bytes()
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

struct Running {
    child: Child,
    stderr: PathBuf,
}

/// Esito dell'attesa della prontezza: la riga dichiarata o l'uscita.
enum Wait {
    Ready(String),
    Exited(String),
}

impl Running {
    fn spawn(scratch: &Scratch) -> Self {
        let stderr = scratch.file(&format!(
            "daemon-{}.err",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut command = Command::new(env!("CARGO_BIN_EXE_totum-daemon"));
        environment(&mut command, scratch.base());
        let child = harness::spawn(command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(
            Stdio::from(File::create(&stderr).expect("log standard error")),
        ))
        .expect("daemon avviato");
        Running { child, stderr }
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
                return Wait::Ready(text);
            }
            if let Some(status) = self.child.try_wait().expect("stato del figlio") {
                return Wait::Exited(format!("{status}\n{text}"));
            }
            assert!(
                Instant::now() < deadline,
                "il daemon non è pronto entro {READY_TIMEOUT:?}\nstderr:\n{text}"
            );
            thread::sleep(POLL);
        }
    }

    fn wait_ready(&mut self) -> String {
        match self.attempt_ready() {
            Wait::Ready(text) => text,
            Wait::Exited(detail) => {
                panic!("il daemon è terminato prima della prontezza: {detail}")
            }
        }
    }

    fn stop(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Avvia il daemon con `channel.json` già scritto, riprovando con una porta
/// nuova se un'altra istanza l'ha occupata fra la scelta della porta effimera
/// e il bind del residente.
fn started_with_channel(scratch: &Scratch) -> (Running, u16) {
    let mut last = String::new();
    for _ in 0..5 {
        let port = free_port();
        scratch.write_document("channel.json", &channel_document(port));
        let mut daemon = Running::spawn(scratch);
        match daemon.attempt_ready() {
            Wait::Ready(_) => return (daemon, port),
            Wait::Exited(detail) => {
                // Una porta occupata fra la scelta e il bind è l'unico esito
                // che la prova riprova: ogni altro rifiuto è un guasto.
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

/// Una richiesta della superficie A sul canale reale della radice, con una
/// connessione breve per ogni scambio.
fn exchange(socket: &Path, id: &str, body: AdminMessage) -> Message {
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
    let mut stream = UnixStream::connect(socket).expect("connessione ad admin.sock");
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
    response
}

fn open_pairing(socket: &Path) -> PairingOpened {
    match exchange(socket, "p6.open", AdminMessage::OpenPairing(OpenPairing {})).body {
        Body::Admin(AdminMessage::PairingOpened(opened)) => opened,
        other => panic!("attesa pairingOpened, trovato {other:?}"),
    }
}

fn status(socket: &Path) -> PairingStatusReport {
    match exchange(
        socket,
        "p6.status",
        AdminMessage::PairingStatus(PairingStatus {}),
    )
    .body
    {
        Body::Admin(AdminMessage::PairingStatusReport(report)) => report,
        other => panic!("attesa pairingStatusReport, trovato {other:?}"),
    }
}

/// Attende una fase della finestra attraverso il canale reale.
fn wait_phase(socket: &Path, expected: PairingPhase) -> PairingStatusReport {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let report = status(socket);
        if report.phase == expected {
            return report;
        }
        assert!(
            Instant::now() < deadline,
            "la finestra non ha raggiunto {expected:?}: {report:?}"
        );
        thread::sleep(POLL);
    }
}

#[test]
fn p6_08_the_resident_pairs_a_controller_and_registers_it_without_grants() {
    let scratch = Scratch::new("endpoint");
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();
    let socket = scratch.state().join("admin.sock");

    let opened = open_pairing(&socket);
    assert!(opened.qr.starts_with("totum://pair/1?"));
    assert_eq!(opened.short_code.len(), 6);
    let qr = parse_qr(&opened.qr);
    assert_eq!(qr.pairing_id, opened.pairing_id);

    let stream =
        TcpStream::connect(("127.0.0.1", port_of(&qr.addresses[0]))).expect("porta QR del daemon");
    let entry = Entry::from_qr(&qr);
    let long_code = qr.long_code.clone();
    let handle = thread::spawn(move || controller::controller(stream, entry, true));

    // Lo stato mostra il controller proposto; la conferma locale passa dal
    // canale amministrativo.
    let report = wait_phase(&socket, PairingPhase::AwaitingConfirmation);
    let pending = report.pending.expect("controller proposto");
    assert_eq!(pending.name, CONTROLLER_NAME);
    assert_eq!(pending.code.len(), 8);
    let decision = exchange(
        &socket,
        "p6.confirm",
        AdminMessage::PairingConfirm(PairingConfirm {
            pairing_id: opened.pairing_id.clone(),
            accepted: true,
            grants: Some(GrantSet::none()),
        }),
    );
    match decision.body {
        Body::Admin(AdminMessage::PairingDecision(decision)) => assert!(decision.accepted),
        other => panic!("attesa pairingDecision, trovato {other:?}"),
    }

    let (side, received) = handle.join().expect("controller");
    assert_eq!(pending.code, side.code);
    let confirmed = wait_phase(&socket, PairingPhase::Confirmed);
    assert_eq!(
        confirmed.pairing_id.as_deref(),
        Some(opened.pairing_id.as_str())
    );

    // Il codice lungo è solo nel QR: nessuna riga di rete lo contiene.
    for line in &received {
        assert!(!line.contains("longCode"), "codice lungo sul filo: {line}");
        assert!(!line.contains(&long_code), "codice lungo sul filo: {line}");
    }

    // Il listener resta in servizio dopo lo scambio.
    let after = status(&socket);
    assert_eq!(after.phase, PairingPhase::Confirmed);

    daemon.stop();

    let root = platform::prepare_root(&scratch.state()).expect("radice verificata");
    let locked = harness::lock(root).expect("lock");
    let shared = locked.share();
    let registry = Administration::open(&shared)
        .expect("amministrazione")
        .registry()
        .expect("registro");
    assert_eq!(registry.controllers().len(), 1);
    let entry = &registry.controllers()[0];
    assert_eq!(entry.name, CONTROLLER_NAME);
    // AD-070: la voce nasce in attesa del primo contatto del telefono, coi
    // grant della conferma (AD-071) — qui l'insieme vuoto.
    assert_eq!(entry.state, ControllerState::Pending);
    assert_eq!(entry.grants, ControllerGrants::none());
    assert!(entry.public_key.is_some());
    assert!(entry.pending_expires_at_ms.is_some());
}

/// D12 P7-02: con il canale abilitato il QR porta la porta del listener che
/// il residente ha già aperto; la porta è canonica e compare una sola volta.
#[test]
fn p7_02_the_open_window_publishes_the_channel_port() {
    let scratch = Scratch::new("channel");
    let (daemon, port) = started_with_channel(&scratch);
    let socket = scratch.state().join("admin.sock");

    let opened = open_pairing(&socket);
    assert!(
        opened.qr.contains(&format!("&tls={port}&addr=")),
        "porta del canale assente dal QR: {}",
        opened.qr
    );
    assert_eq!(
        opened.qr.matches("&tls=").count(),
        1,
        "porta duplicata: {}",
        opened.qr
    );
    let (before, after) = opened.qr.split_once("&tls=").expect("parametro del canale");
    assert!(
        before.contains("&name="),
        "il canale precede il nome: {}",
        opened.qr
    );
    assert!(
        after.starts_with(&format!("{port}&addr=")),
        "porta non canonica: {}",
        opened.qr
    );

    // La porta dichiarata è quella del listener vero: il canale risponde.
    channel_loopback::connect(port).expect("canale in ascolto");

    daemon.stop();
}

/// D12 P7-02 (complemento): senza `channel.json` il QR resta quello di P6.
#[test]
fn p7_02_without_a_channel_the_qr_carries_no_tls() {
    let scratch = Scratch::new("nochannel");
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();
    let socket = scratch.state().join("admin.sock");

    let opened = open_pairing(&socket);
    assert!(
        !opened.qr.contains("tls="),
        "parametro del canale inatteso: {}",
        opened.qr
    );
    assert!(opened.qr.contains("&addr="), "{}", opened.qr);

    daemon.stop();
}
