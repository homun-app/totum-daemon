//! Prove d'integrazione della named pipe amministrativa (D5.3).
//!
//! Il binario reale `totum-daemon` viene copiato accanto al test, così il
//! processo server è esattamente `totum-daemon.exe` nella directory del client
//! in esecuzione: la verifica del percorso immagine del client è esercitata
//! senza scorciatoie. `LOCALAPPDATA` è reindirizzata sotto una base temporanea;
//! il nome della pipe deriva dal SID dell'account e non da un percorso, quindi
//! due esecuzioni concorrenti sullo stesso account si escludono a vicenda.
//!
//! La prova è unica e sequenziale: crea, interroga, osteggia il listener,
//! verifica il rifiuto di una seconda istanza e lo arresta in modo ordinato
//! con `shutdown` (D15, AD-051), l'unico percorso su Windows. Nessun profilo
//! reale è toccato.

#![cfg(target_os = "windows")]

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use totum_daemon::admin::{self, AdminError};

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const EXIT_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(10);
const PIPE_PREFIX: &str = r"\\.\pipe\totum-admin-S-1-5-";

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        // `std::env::temp_dir()` può puntare al profilo dell'utente che ha
        // avviato il processo: l'albero di lavoro sotto `target/` è invece
        // posseduto dall'account che esegue la prova, come in `startup.rs`.
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/admin-windows-tests");
        fs::create_dir_all(&base).expect("directory base creabile");
        let path = base.join(format!("run-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).expect("directory di prova creabile");
        Scratch { path }
    }

    fn local_app_data(&self) -> PathBuf {
        self.path.join("localappdata")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct Running {
    child: Child,
    stderr: PathBuf,
}

impl Running {
    fn spawn(scratch: &Scratch, binary: &Path, label: &str) -> Self {
        let logs = scratch.path.join("logs");
        fs::create_dir_all(&logs).expect("directory dei log creabile");
        let stderr = logs.join(format!("{label}.err"));
        let child = Command::new(binary)
            .env("LOCALAPPDATA", scratch.local_app_data())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(
                File::create(&stderr).expect("log standard error"),
            ))
            .spawn()
            .expect("daemon avviato");
        Running { child, stderr }
    }

    fn wait_ready(&mut self) -> String {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let stderr = fs::read_to_string(&self.stderr).unwrap_or_default();
            if let Some(marker) = stderr.find(" pronto:")
                && stderr[marker..].contains('\n')
            {
                return stderr;
            }
            if let Some(status) = self.child.try_wait().expect("stato del figlio") {
                panic!("il daemon è terminato prima della prontezza: {status}\nstderr:\n{stderr}");
            }
            if Instant::now() >= deadline {
                panic!("il daemon non è pronto entro {READY_TIMEOUT:?}\nstderr:\n{stderr}");
            }
            std::thread::sleep(POLL);
        }
    }

    fn stderr(&self) -> String {
        fs::read_to_string(&self.stderr).unwrap_or_default()
    }

    /// Attende la fine del processo entro la pazienza della prova (D15).
    fn wait_exit(&mut self) -> std::process::ExitStatus {
        let deadline = Instant::now() + EXIT_TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().expect("stato del figlio") {
                return status;
            }
            if Instant::now() >= deadline {
                panic!(
                    "il daemon non termina entro {EXIT_TIMEOUT:?}\nstderr:\n{}",
                    self.stderr()
                );
            }
            std::thread::sleep(POLL);
        }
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

/// Apre una connessione grezza alla pipe, senza verifica del server.
fn connect(endpoint: &Path) -> File {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(endpoint)
        .expect("pipe amministrativa raggiungibile")
}

fn wait_daemon_back(endpoint: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match admin::query_status(endpoint) {
            Ok(_) => return,
            Err(error) => {
                if Instant::now() >= deadline {
                    panic!("il listener non è tornato in servizio: {error}");
                }
                std::thread::sleep(POLL);
            }
        }
    }
}

fn run_daemon_and_refuse_second(binary: &Path) {
    let scratch = Scratch::new();
    let mut first = Running::spawn(&scratch, binary, "first");
    let stderr = first.wait_ready();
    assert!(
        stderr.contains(&format!("endpoint amministrativo {PIPE_PREFIX}")),
        "la prontezza dichiara la pipe derivata dal SID:\n{stderr}"
    );
    assert!(
        stderr.contains("al massimo 8 connessioni contemporanee"),
        "la prontezza dichiara il limite di connessioni:\n{stderr}"
    );

    let endpoint = admin::status_endpoint().expect("scoperta della pipe");
    assert!(
        endpoint.to_string_lossy().starts_with(PIPE_PREFIX),
        "la scoperta deriva lo stesso nome della prontezza: {}",
        endpoint.display()
    );

    let report = admin::query_status(&endpoint).expect("server verificato risponde");
    assert_eq!(report.hub_version, env!("CARGO_PKG_VERSION"));

    // Frame vuoto: il prefisso di lunghezza zero chiude la connessione.
    let mut stream = connect(&endpoint);
    stream.write_all(&[0, 0, 0, 0]).expect("prefisso scritto");
    drop(stream);
    wait_daemon_back(&endpoint);

    // Frame oltre il limite: 1 MiB + 1, rifiutato prima di allocare il corpo.
    let mut stream = connect(&endpoint);
    stream
        .write_all(&[0x00, 0x10, 0x00, 0x01])
        .expect("prefisso scritto");
    drop(stream);
    wait_daemon_back(&endpoint);

    // JSON non valido e frame troncato.
    let mut stream = connect(&endpoint);
    stream
        .write_all(&[0, 0, 0, 2, b'{', b'}'])
        .expect("frame scritto");
    drop(stream);
    wait_daemon_back(&endpoint);
    let mut stream = connect(&endpoint);
    stream
        .write_all(&[0, 0, 0, 10, b'{'])
        .expect("prefisso e un byte");
    drop(stream);
    wait_daemon_back(&endpoint);

    // Un client lento occupa un solo slot: un altro client riceve comunque
    // risposta entro la scadenza della prova.
    let slow = connect(&endpoint);
    let started = Instant::now();
    admin::query_status(&endpoint).expect("client valido servito accanto a uno lento");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "il client valido non è stato servito accanto a uno lento"
    );
    drop(slow);

    // Una seconda istanza con una radice diversa supera il lock e incontra il
    // nome della pipe, che è per account e non per radice: è rifiutata dalla
    // prima istanza esclusiva senza rimuovere la pipe in servizio.
    let mut second = Command::new(binary)
        .env("LOCALAPPDATA", scratch.path.join("second-appdata"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("seconda istanza avviata");
    let deadline = Instant::now() + EXIT_TIMEOUT;
    let status = loop {
        if let Some(status) = second.try_wait().expect("stato della seconda istanza") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = second.kill();
            let _ = second.wait();
            panic!("la seconda istanza non è terminata entro {EXIT_TIMEOUT:?}");
        }
        std::thread::sleep(POLL);
    };
    let mut stderr = String::new();
    second
        .stderr
        .take()
        .expect("stderr della seconda istanza")
        .read_to_string(&mut stderr)
        .expect("stderr leggibile");
    assert_eq!(
        status.code(),
        Some(1),
        "uscita della seconda istanza: {stderr}"
    );
    assert!(
        stderr.contains("pipe") && stderr.contains("già occupato"),
        "la seconda istanza diagnostica il nome occupato:\n{stderr}"
    );
    assert!(
        !stderr.contains(" pronto:"),
        "una seconda istanza non dichiara la prontezza:\n{stderr}"
    );
    admin::query_status(&endpoint).expect("la pipe della prima istanza resta in servizio");

    // Arresto ordinato del D15 (AD-051): su Windows un processo senza console
    // non riceve segnali e l'arresto passa soltanto dal canale. `shutdown` è
    // accettato, il processo esce con 0 e la pipe — che sparisce con l'ultimo
    // handle — non è più raggiungibile.
    admin::request_shutdown(&endpoint).expect("shutdownAccepted sulla pipe");
    let status = first.wait_exit();
    let stderr = first.stderr();
    assert_eq!(status.code(), Some(0), "uscita ordinata:\n{stderr}");
    assert!(
        stderr.contains("totum-daemon: arresto ordinato richiesto (canale amministrativo)")
            && stderr.contains("totum-daemon: arresto ordinato completato"),
        "righe di avvio e di fine dell'arresto:\n{stderr}"
    );
    assert!(!stderr.contains(" fallito: "), "{stderr}");

    // Un endpoint inesistente è una diagnosi di daemon non in esecuzione.
    match admin::query_status(&endpoint) {
        Err(AdminError::EndpointAbsent { .. }) => {}
        other => panic!("atteso EndpointAbsent dopo l'arresto, osservato {other:?}"),
    }
    // La richiesta di arresto, a daemon fermo, non è mai accettata per
    // assenza di risposta.
    assert!(matches!(
        admin::request_shutdown(&endpoint),
        Err(AdminError::EndpointAbsent { .. })
    ));
}

#[test]
fn the_pipe_is_exclusive_verified_and_survives_hostile_clients() {
    let current = std::env::current_exe().expect("percorso del test");
    let binary = current
        .parent()
        .expect("directory del test")
        .join("totum-daemon.exe");
    fs::copy(env!("CARGO_BIN_EXE_totum-daemon"), &binary).expect("binario del daemon copiato");
    run_daemon_and_refuse_second(&binary);
}
