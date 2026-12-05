//! Prove della modalità dedotta dal nome dell'eseguibile dell'adapter di
//! riferimento (M3.3): `totum-reference-adapter-<modalità>`, con o senza
//! `.exe`, è quella modalità; senza suffisso è la predefinita; un suffisso
//! sconosciuto è un errore con uscita diversa da zero; un argomento esplicito
//! prevale sul nome.
//!
//! Il binario reale viene copiato con i nomi da provare in una directory
//! temporanea sotto `target/`: è ciò che fa chi usa l'adapter su Windows, dove
//! non esiste uno script che passi la modalità.
//!
//! Copie e avvii dell'eseguibile si escludono per tutto il processo di prova
//! ([`EXECUTABLES`]). Su Linux `execve` risponde `ETXTBSY` — «Text file busy» —
//! a un eseguibile che chiunque tenga aperto in scrittura; `fs::copy` chiude i
//! suoi file prima di tornare, ma un `fork` di un altro thread mentre una
//! copia è aperta ne copia il descrittore nel figlio, che lo tiene fino al
//! proprio `exec`. In quella finestra l'eseguibile appena copiato, avviato
//! dal thread che lo ha copiato, non parte.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};

use totum_contract::ids::{ProductId, TechnicalSurfaceId};
use totum_daemon::adapter_host::{AdapterHost, HostConfig};

/// `receiveInput` è dichiarata dall'adapter soltanto nelle modalità che
/// segnalano richieste del runtime: distingue `requests` da `normal`.
const INPUT: &str = "receiveInput";

/// Numerazione delle copie del processo.
static NEXT: AtomicU32 = AtomicU32::new(0);

/// Copie e avvii dell'eseguibile dell'intero processo di prova.
///
/// Le prove girano su thread concorrenti e ognuna copia l'eseguibile e lo
/// avvia più volte. Finché una copia è aperta in scrittura, il figlio di un
/// `fork` di un altro thread — `Command::spawn`, con cui l'host avvia
/// l'adapter e la prova esegue l'eseguibile — ne eredita il descrittore e lo
/// tiene fino al proprio `exec`: l'eseguibile appena copiato riceve `ETXTBSY`
/// se viene avviato in quel frattempo. Con copie e avvii mutuamente esclusi
/// nessun figlio eredita mai il descrittore di una copia, e la gara non esiste
/// invece di essere ritentata.
static EXECUTABLES: Mutex<()> = Mutex::new(());

/// Esegue l'azione — una copia o un avvio — fuori dalla finestra di ogni
/// altra.
fn exclusive<T>(action: impl FnOnce() -> T) -> T {
    let _guard = EXECUTABLES.lock().unwrap_or_else(PoisonError::into_inner);
    action()
}

struct Copies(PathBuf);

impl Copies {
    fn new() -> Self {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/adapter-name-tests");
        fs::create_dir_all(&base).expect("directory di prova");
        let path = base.join(format!(
            "{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).expect("directory di prova");
        Copies(path)
    }

    /// L'adapter copiato con il nome di file indicato, in un file nuovo — il
    /// nome conta, perché è da lì che si deduce la modalità —, in una
    /// directory propria: lo stesso nome non si riscrive mai sopra un
    /// eseguibile già avviato.
    ///
    /// `fs::copy` chiude il file prima di tornare, e nessun avvio parte mentre
    /// è aperto: il descrittore di scrittura non sopravvive alla copia.
    fn named(&self, file_name: &str) -> PathBuf {
        let directory = self
            .0
            .join(format!("copy-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir(&directory).expect("directory della copia");
        let path = directory.join(file_name);
        exclusive(|| {
            fs::copy(env!("CARGO_BIN_EXE_totum-reference-adapter"), &path)
                .expect("adapter di riferimento copiato");
        });
        path
    }
}

impl Drop for Copies {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn host(program: PathBuf, argument: Option<&str>) -> AdapterHost {
    let mut config = HostConfig::new(
        program,
        ProductId::new("reference").expect("prodotto sintetico"),
        TechnicalSurfaceId::new("synthetic").expect("superficie sintetica"),
    )
    .expect("configurazione dell'host");
    if let Some(argument) = argument {
        config.arguments.push(argument.into());
    }
    AdapterHost::new(config)
}

/// Avvia l'adapter e restituisce le capability dichiarate nell'hello.
fn declared_by(program: PathBuf, argument: Option<&str>) -> Vec<String> {
    let mut host = host(program, argument);
    // `start` è il `fork` del processo: avviene fuori dalla finestra di ogni
    // copia.
    exclusive(|| host.start()).expect("avvio dell'adapter di riferimento");
    let declared: Vec<String> = host
        .hello()
        .expect("hello dell'adapter")
        .declared_capabilities
        .iter()
        .map(|capability| capability.as_str().to_owned())
        .collect();
    host.stop().expect("arresto cooperativo");
    declared
}

/// Esegue l'eseguibile, con gli argomenti dati, fino all'uscita e fuori dalla
/// finestra di ogni copia.
fn run(program: &Path, arguments: &[&str]) -> std::process::Output {
    exclusive(|| {
        Command::new(program)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .expect("adapter eseguito")
    })
}

fn has_input(capabilities: &[String]) -> bool {
    capabilities.iter().any(|capability| capability == INPUT)
}

#[test]
fn the_mode_is_deduced_from_the_executable_name() {
    let copies = Copies::new();

    // `totum-reference-adapter-requests`, senza argomenti, è la modalità
    // `requests`: lo dice l'hello.
    let named = declared_by(copies.named("totum-reference-adapter-requests"), None);
    assert!(has_input(&named), "{named:?}");

    // Con l'estensione di Windows il nome dichiara la stessa modalità.
    let with_extension = declared_by(copies.named("totum-reference-adapter-requests.exe"), None);
    assert_eq!(with_extension, named, "{with_extension:?}");

    // Senza suffisso resta la modalità predefinita, `normal`.
    let plain = declared_by(copies.named("totum-reference-adapter"), None);
    assert!(!has_input(&plain), "{plain:?}");
    let plain_extension = declared_by(copies.named("totum-reference-adapter.exe"), None);
    assert_eq!(plain_extension, plain, "{plain_extension:?}");

    // Il nome dell'eseguibile di prova non porta suffissi: è la predefinita.
    let default = declared_by(
        PathBuf::from(env!("CARGO_BIN_EXE_totum-reference-adapter")),
        None,
    );
    assert_eq!(default, plain, "{default:?}");
}

#[test]
fn an_explicit_argument_prevails_over_the_executable_name() {
    let copies = Copies::new();

    // Un nome che dichiara `requests` e un argomento `normal`: vince
    // l'argomento.
    let overridden = declared_by(
        copies.named("totum-reference-adapter-requests"),
        Some("normal"),
    );
    assert!(!has_input(&overridden), "{overridden:?}");

    // Un nome senza suffisso e un argomento `requests`: vince l'argomento.
    let explicit = declared_by(copies.named("totum-reference-adapter"), Some("requests"));
    assert!(has_input(&explicit), "{explicit:?}");
}

#[test]
fn an_unknown_suffix_exits_with_an_error_before_the_hello() {
    let copies = Copies::new();
    for name in [
        "totum-reference-adapter-bogus",
        "totum-reference-adapter-bogus.exe",
    ] {
        let path = copies.named(name);
        let output = run(&path, &[]);
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert_ne!(output.status.code(), Some(0), "{name}: {stderr}");
        assert_eq!(output.status.code(), Some(2), "{name}: {stderr}");
        assert!(
            stderr.contains("unknown mode `bogus`"),
            "{name}: la diagnosi nomina il suffisso: {stderr}"
        );
        assert!(
            output.stdout.is_empty(),
            "{name}: nessun hello prima dell'errore"
        );
    }

    // Una modalità sconosciuta passata come argomento resta un errore, con la
    // stessa uscita: il nome non aggiunge modalità.
    let path = copies.named("totum-reference-adapter");
    let output = run(&path, &["bogus"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
}

#[test]
fn the_hello_of_every_name_derivable_mode_is_the_hello_of_the_argument() {
    let copies = Copies::new();
    // Per due modalità con richieste il nome e l'argomento danno lo stesso
    // hello: la via del nome non cambia l'handshake.
    for mode in ["local-decision", "stray-request", "failed-delivery"] {
        let by_name = declared_by(
            copies.named(&format!("totum-reference-adapter-{mode}")),
            None,
        );
        let by_argument = declared_by(copies.named("totum-reference-adapter"), Some(mode));
        assert_eq!(by_name, by_argument, "{mode}");
        assert!(has_input(&by_name), "{mode}: {by_name:?}");
    }
}
