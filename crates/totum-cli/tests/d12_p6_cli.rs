//! Prove di processo P6-09 della console di pairing di `totum pair`.
//!
//! Con il daemon presente la console apre la finestra sul canale
//! amministrativo: la prova la serve con un endpoint finto che parla lo stesso
//! contratto sulla radice verificata, così QR, codice breve, conferma su
//! `/dev/tty` ed esito sono verificati senza la cerimonia crittografica (che
//! resta nelle prove del daemon). Con il daemon fermo la prova verifica che la
//! cerimonia a stdio di D12 sia invariata.

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use totum_contract::surface_a::{
    PairingDecision, PairingOpened, PairingPending, PairingPhase, PairingStatusReport,
};
use totum_contract::{
    ADMIN_SURFACE_VERSION, AdminMessage, ApiSurface, Body, CorrelationId, Envelope, Message,
    decode, encode,
};
use totum_daemon::{identity, platform};

const PATIENCE: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(10);

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-cli-p6");
        fs::create_dir_all(base).expect("directory base creabile");
        let path = base.join(format!(
            "{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).expect("directory di prova creabile");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
            .expect("permessi della directory di prova");
        Scratch { path }
    }

    fn state(&self) -> PathBuf {
        #[cfg(target_os = "macos")]
        {
            self.path.join("Library/Application Support/Totum")
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.path.join("state/totum")
        }
    }

    fn initialize(&self) -> PathBuf {
        let state = self.state();
        fs::create_dir_all(&state).expect("radice di prova creabile");
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700))
            .expect("permessi della radice di prova");
        let verified = platform::prepare_root(&state).expect("radice verificata");
        let mut locked = platform::lock(verified).expect("lock della radice");
        identity::initialize(&mut locked).expect("identità inizializzata");
        state
    }

    fn environment(&self, command: &mut Command) {
        command.env("HOME", &self.path);
        if cfg!(not(target_os = "macos")) {
            command.env("XDG_STATE_HOME", self.path.join("state"));
            command.env("XDG_CONFIG_HOME", self.path.join("config"));
        }
    }

    fn totum(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_totum"));
        self.environment(&mut command);
        command
    }

    /// La console su un terminale vero: la conferma locale legge `/dev/tty`.
    fn console(&self) -> Command {
        let program = Path::new(env!("CARGO_BIN_EXE_totum"));
        let mut command = Command::new("script");
        #[cfg(target_os = "macos")]
        {
            command.arg("-q").arg("/dev/null").arg(program).arg("pair");
        }
        #[cfg(not(target_os = "macos"))]
        {
            command
                .arg("-q")
                .arg("-e")
                .arg("-c")
                .arg(format!("'{}' pair", program.display()))
                .arg("/dev/null");
        }
        self.environment(&mut command);
        command
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn hex(byte: u8, length: usize) -> String {
    format!("{byte:02x}").repeat(length / 2)
}

fn read_request(stream: &mut UnixStream) -> Message {
    let mut header = [0u8; 4];
    stream.read_exact(&mut header).expect("intestazione");
    let mut document = vec![0u8; u32::from_be_bytes(header) as usize];
    stream.read_exact(&mut document).expect("corpo");
    decode(&document).expect("richiesta decodificabile")
}

fn respond(stream: &mut UnixStream, request: &Message, body: AdminMessage) {
    let id = request.envelope.message_id.as_str();
    let mut envelope = Envelope::new(
        ApiSurface::Admin,
        ADMIN_SURFACE_VERSION,
        request.envelope.message_id.clone(),
        body.message_type(),
    );
    envelope.correlation_id = Some(CorrelationId::new(id).expect("correlazione"));
    let text = encode(&Message {
        envelope,
        body: Body::Admin(body),
    })
    .expect("risposta codificabile");
    stream
        .write_all(&(text.len() as u32).to_be_bytes())
        .expect("intestazione della risposta");
    stream
        .write_all(text.as_bytes())
        .expect("corpo della risposta");
    stream.flush().expect("flush");
}

/// Endpoint finto: apre, mostra il controller in attesa e chiude con
/// l'accettazione locale, come il servizio del residente.
fn serve(listener: UnixListener, opened: PairingOpened, check: String) {
    let deadline = Instant::now() + PATIENCE;
    listener
        .set_nonblocking(true)
        .expect("listener non bloccante");
    let mut confirmed = false;
    while Instant::now() < deadline {
        let stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(POLL);
                continue;
            }
            Err(error) => panic!("accettazione fallita: {error}"),
        };
        let mut stream = stream;
        // Su macOS lo stream accettato eredita `O_NONBLOCK` dal listener:
        // senza questo la lettura può fallire con `WouldBlock` prima che la
        // console abbia scritto la richiesta.
        stream
            .set_nonblocking(false)
            .expect("stream accettato bloccante");
        let request = read_request(&mut stream);
        let Body::Admin(body) = &request.body else {
            continue;
        };
        match body {
            AdminMessage::OpenPairing(_) => {
                respond(
                    &mut stream,
                    &request,
                    AdminMessage::PairingOpened(opened.clone()),
                );
            }
            AdminMessage::PairingStatus(_) => {
                let report = if confirmed {
                    PairingStatusReport {
                        phase: PairingPhase::Confirmed,
                        pairing_id: Some(opened.pairing_id.clone()),
                        expires_at_ms: Some(opened.expires_at_ms),
                        pending: None,
                        reason: None,
                    }
                } else {
                    PairingStatusReport {
                        phase: PairingPhase::AwaitingConfirmation,
                        pairing_id: Some(opened.pairing_id.clone()),
                        expires_at_ms: Some(opened.expires_at_ms),
                        pending: Some(PairingPending {
                            code: "87654321".to_owned(),
                            name: "Controller di prova".to_owned(),
                            fingerprint: hex(0x5a, 16),
                            controller_id: hex(0x3c, 32),
                        }),
                        reason: None,
                    }
                };
                respond(
                    &mut stream,
                    &request,
                    AdminMessage::PairingStatusReport(report),
                );
                if confirmed {
                    return;
                }
            }
            AdminMessage::PairingConfirm(confirm) => {
                assert_eq!(confirm.pairing_id, check, "identificativo della finestra");
                confirmed = confirm.accepted;
                respond(
                    &mut stream,
                    &request,
                    AdminMessage::PairingDecision(PairingDecision {
                        accepted: confirm.accepted,
                        reason: None,
                    }),
                );
            }
            other => panic!("richiesta inattesa: {other:?}"),
        }
    }
    panic!("l'endpoint finto non ha concluso la finestra entro {PATIENCE:?}");
}

fn synthetic_opened(with_channel: bool) -> PairingOpened {
    let pairing_id = hex(0x11, 32);
    let expires_at_ms = now_ms() + 120_000;
    let channel = if with_channel { "&tls=7777" } else { "" };
    let qr = format!(
        "totum://pair/1?id={pairing_id}&code={}&salt={}&exp={expires_at_ms}&pin={}&name=Computer+di+prova{channel}&addr=127.0.0.1:45678",
        hex(0x22, 64),
        hex(0x33, 32),
        hex(0x44, 64),
    );
    PairingOpened {
        pairing_id,
        qr,
        manual: vec!["127.0.0.1:45679".to_owned()],
        short_code: "123456".to_owned(),
        expires_at_ms,
    }
}

/// Avvia la console su un terminale vero contro l'endpoint finto e
/// restituisce il transcript.
fn run_console(opened: PairingOpened) -> String {
    let scratch = Scratch::new("console");
    let state = scratch.initialize();
    let socket = state.join("admin.sock");
    let listener = UnixListener::bind(&socket).expect("endpoint finto");
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).expect("protezione del socket");
    let pairing_id = opened.pairing_id.clone();
    let server = thread::spawn(move || serve(listener, opened, pairing_id));

    let mut child = scratch
        .console()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("console avviata");
    // La risposta resta nel buffer canonico del terminale finché la console
    // non la chiede; il descrittore resta aperto per tutta la cerimonia.
    let mut stdin: ChildStdin = child.stdin.take().expect("stdin della console");
    stdin.write_all(b"si\n").expect("risposta di conferma");
    stdin.flush().expect("flush");

    let output = child.wait_with_output().expect("esito della console");
    drop(stdin);
    let transcript = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success(),
        "la console è uscita con {}:\n{transcript}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    server.join().expect("endpoint finto");
    transcript
}

#[test]
fn p6_09_the_console_pairs_and_reports_the_outcome_on_a_terminal() {
    let transcript = run_console(synthetic_opened(true));
    for line in [
        "Finestra di pairing aperta su questo computer.",
        "URI: totum://pair/1?",
        "Canale TLS: porta 7777",
        "Codice breve: 123456",
        "Controller: Controller di prova",
        "Codice di verifica: 87654321",
        "Decisione: accettata",
        "Pairing confermato.",
    ] {
        assert!(
            transcript.contains(line),
            "riga assente: {line}\n{transcript}"
        );
    }
}

#[test]
fn p7_04_the_console_reports_a_disabled_channel() {
    let transcript = run_console(synthetic_opened(false));
    assert!(
        transcript.contains("Canale TLS: non abilitato (totum channel enable)"),
        "avviso del canale assente:\n{transcript}"
    );
    assert!(
        !transcript.contains("Canale TLS: porta"),
        "porta del canale inattesa:\n{transcript}"
    );
}

#[test]
fn p6_09_without_a_resident_the_stdio_ceremony_is_unchanged() {
    let scratch = Scratch::new("stdio");
    scratch.initialize();

    let mut child = scratch
        .totum()
        .arg("pair")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("cerimonia a stdio avviata");
    let stdout = child.stdout.take().expect("stdout della cerimonia");
    let mut reader = BufReader::new(stdout);
    let mut window = String::new();
    reader.read_line(&mut window).expect("prima riga");
    let _ = child.kill();
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = std::io::Read::read_to_string(&mut pipe, &mut stderr);
    }
    let status = child.wait();

    assert!(
        window.contains("\"kind\":\"window\""),
        "attesa finestra a stdio, trovato: {window:?}; uscita {status:?}; stderr: {stderr}"
    );
    assert_eq!(field(&window, "pairingId").len(), 32);
    let long_code = field(&window, "longCode");
    assert!(
        is_lower_hex(long_code, 64),
        "codice lungo non valido: {long_code}"
    );
    assert_eq!(field(&window, "salt").len(), 32);
    let short_code = field(&window, "shortCode");
    assert!(
        short_code.len() == 6 && short_code.bytes().all(|byte| byte.is_ascii_digit()),
        "codice breve non valido: {short_code}"
    );
    assert!(
        number_field(&window, "expiresAtMs") > now_ms(),
        "scadenza non futura: {window}"
    );
}

fn is_lower_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn field<'a>(line: &'a str, name: &str) -> &'a str {
    let key = format!("\"{name}\":\"");
    let start = line
        .find(&key)
        .unwrap_or_else(|| panic!("campo {name} assente: {line}"))
        + key.len();
    let end = start + line[start..].find('"').expect("chiusura del campo");
    &line[start..end]
}

fn number_field(line: &str, name: &str) -> u64 {
    let key = format!("\"{name}\":");
    let start = line
        .find(&key)
        .unwrap_or_else(|| panic!("campo {name} assente: {line}"))
        + key.len();
    line[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .expect("numero del campo")
}
