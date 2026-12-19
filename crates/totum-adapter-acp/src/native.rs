//! Primitive native dell'account e del processo: l'**unico** modulo con
//! codice `unsafe` del crate.
//!
//! Quattro chiamate di libreria C, senza alternative sicure in `std` e senza
//! dipendenze oltre a quelle ammesse da AD-056 e AD-057, e — su Linux — una
//! lettura di `/proc`:
//!
//! - `peer_uid`: UID effettivo dell'altro estremo di un socket Unix, con
//!   `getpeereid` su macOS e `SO_PEERCRED` su Linux, come nel canale
//!   amministrativo del daemon (AD-015, AD-023) e nell'adapter di Claude Code;
//! - `euid`: UID effettivo del processo corrente, il termine di confronto;
//! - `parent_pid`: PID del processo padre dell'hook;
//! - `session_pid`: PID del processo `gemini` a cui l'hook attribuisce il
//!   segnale e che tiene viva una sessione osservata dal terminale (AD-057)
//!   — su Linux, senza codice `unsafe`, risalendo da `/proc` la catena delle
//!   shell a cui è stato affidato un comando, che terminano insieme all'hook;
//! - `process_alive`: se un PID appartiene ancora a un processo vivo, con
//!   `kill(pid, 0)`, per il controllo periodico sulle sessioni osservate dal
//!   terminale (AD-057).
//!
//! Le parti riguardano macOS e Linux, gli stessi sistemi dell'adapter di
//! Claude Code: `peer_uid` non esiste altrove, quindi il socket degli hook non
//! compila su altri sistemi Unix. Ogni blocco `unsafe` ha un commento
//! `SAFETY:`; il resto del crate vieta il codice `unsafe` (`#![deny(unsafe_code)]`
//! in `lib.rs` e negli eseguibili).

#![allow(unsafe_code)]

#[cfg(target_os = "linux")]
use std::fs;
use std::io;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixStream;

/// `ESRCH`: nessun processo con quel PID. È 3 su macOS, Linux e i BSD.
const ESRCH: i32 = 3;

/// UID effettivo del peer di un socket di dominio Unix.
///
/// Il descrittore deve appartenere a un socket connesso. Un errore è
/// restituito al chiamante e non diventa mai un UID predefinito: una
/// credenziale illeggibile chiude la connessione senza leggerla.
#[cfg(target_os = "macos")]
pub(crate) fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    let mut euid: u32 = 0;
    let mut egid: u32 = 0;
    // SAFETY: il descrittore è valido per la durata della chiamata e i due
    // puntatori indicano variabili locali vive di tipo `uid_t`/`gid_t` (u32 su
    // macOS); `getpeereid` non conserva i puntatori dopo il ritorno.
    let status = unsafe { getpeereid(stream.as_raw_fd(), &mut euid, &mut egid) };
    if status == 0 {
        Ok(euid)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// UID effettivo del peer di un socket di dominio Unix.
///
/// Su Linux le credenziali dell'altro estremo si leggono con `SO_PEERCRED`,
/// che il kernel fissa al momento della connessione. Come su macOS non prova
/// la firma dell'eseguibile: due processi dello stesso account restano
/// indistinguibili. Una dimensione inattesa della struttura è un errore
/// esplicito, non un UID predefinito.
#[cfg(target_os = "linux")]
pub(crate) fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    #[repr(C)]
    struct Credentials {
        pid: std::ffi::c_int,
        uid: u32,
        gid: u32,
    }
    const SOL_SOCKET: std::ffi::c_int = 1;
    const SO_PEERCRED: std::ffi::c_int = 17;
    let mut credentials = Credentials {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut length = std::mem::size_of::<Credentials>() as u32;
    // SAFETY: il descrittore è valido per la durata della chiamata, il
    // puntatore indica una variabile locale viva e `length` dichiara la sua
    // dimensione; `getsockopt` non conserva i puntatori dopo il ritorno.
    let status = unsafe {
        getsockopt(
            stream.as_raw_fd(),
            SOL_SOCKET,
            SO_PEERCRED,
            (&mut credentials as *mut Credentials).cast(),
            &mut length,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    if length as usize != std::mem::size_of::<Credentials>() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "credenziali del peer di dimensione inattesa",
        ));
    }
    Ok(credentials.uid)
}

/// UID effettivo del processo corrente.
#[cfg(unix)]
pub(crate) fn euid() -> u32 {
    // SAFETY: `geteuid` non ha precondizioni, non legge né scrive memoria
    // del chiamante e non può fallire.
    unsafe { geteuid() }
}

/// PID del processo padre dell'hook.
#[cfg(unix)]
pub(crate) fn parent_pid() -> u32 {
    // SAFETY: `getppid` non ha precondizioni, non legge né scrive memoria
    // del chiamante e non può fallire; per un processo vivo il risultato è un
    // PID positivo, che `pid_t` (i32) rappresenta senza segno.
    unsafe { getppid() as u32 }
}

/// PID del processo che tiene viva la sessione osservata dal terminale
/// (AD-057): quello che l'hook nomina nella cornice e di cui l'adapter
/// controlla periodicamente la vita. È anche il termine di confronto con cui
/// l'adapter riconosce gli hook del proprio figlio `gemini --acp`.
///
/// Gemini CLI esegue il comando dell'hook con `/bin/sh -c`. La `sh` di macOS
/// sostituisce se stessa con un comando semplice, quindi il padre dell'hook è
/// il processo `gemini`. Su Linux non è detto: Debian e Ubuntu applicano a
/// `dash` una correzione che disattiva quella sostituzione, e il padre
/// dell'hook è una shell che termina insieme a lui — il controllo vedrebbe
/// un processo già finito e la sessione uscirebbe dalla discovery entro
/// l'intervallo, per poi tornare al segnale successivo. Su Linux si risale
/// allora la catena degli antenati, leggendo `/proc`, e ci si ferma al primo
/// processo che non sia una shell a cui è stato affidato un comando con `-c`;
/// sugli altri sistemi vale il padre.
#[cfg(target_os = "linux")]
pub(crate) fn session_pid() -> u32 {
    session_ancestor(parent_pid(), command_runner_parent)
}

/// Vedi la versione di Linux: dove `/bin/sh -c` sostituisce se stessa col
/// comando, il padre dell'hook è il processo della sessione.
#[cfg(not(target_os = "linux"))]
pub(crate) fn session_pid() -> u32 {
    parent_pid()
}

/// Quanti antenati si risalgono al massimo: più shell `sh -c` di così non
/// stanno fra l'hook e il suo processo, e il limite chiude anche una catena
/// che torna su se stessa.
#[cfg(any(target_os = "linux", test))]
const MAX_ANCESTORS: usize = 8;

/// I nomi con cui una shell compare in `argv[0]` quando le si affida un
/// comando: quello con cui è stata invocata, non il percorso.
#[cfg(any(target_os = "linux", test))]
const SHELLS: [&str; 12] = [
    "sh", "dash", "bash", "zsh", "ksh", "ksh93", "mksh", "oksh", "ash", "hush", "yash", "posh",
];

/// Risale la catena a partire da `first`: per ogni processo che è una shell
/// a cui è stato affidato un comando — e che dunque termina insieme al
/// comando — passa a suo padre, e si ferma al primo che non lo è.
/// `runner_parent` dà il padre di un simile processo e `None` per ogni altro.
#[cfg(any(target_os = "linux", test))]
fn session_ancestor(first: u32, mut runner_parent: impl FnMut(u32) -> Option<u32>) -> u32 {
    let mut pid = first;
    for _ in 0..MAX_ANCESTORS {
        let Some(parent) = runner_parent(pid) else {
            break;
        };
        pid = parent;
    }
    pid
}

/// Il padre di `pid`, da `/proc`, se `pid` è una shell a cui è stato
/// affidato un comando con `-c`; `None` per ogni altro processo, se `/proc`
/// non si legge o se il padre non è un processo (0 o 1). Si legge mentre
/// l'hook è in esecuzione, quindi mentre quella shell è viva e lo attende.
#[cfg(target_os = "linux")]
fn command_runner_parent(pid: u32) -> Option<u32> {
    let directory = format!("/proc/{pid}");
    let command_line = fs::read(format!("{directory}/cmdline")).ok()?;
    if !runs_a_command(&command_line) {
        return None;
    }
    let status = fs::read_to_string(format!("{directory}/status")).ok()?;
    parent_in_status(&status).filter(|parent| *parent > 1)
}

/// Vero se una riga di comando di `/proc` è quella di una shell a cui è
/// stato affidato un comando: `<shell> -c <comando>`.
#[cfg(any(target_os = "linux", test))]
fn runs_a_command(command_line: &[u8]) -> bool {
    let mut arguments = command_line
        .split(|byte| *byte == 0)
        .filter(|argument| !argument.is_empty());
    let Some(program) = arguments.next() else {
        return false;
    };
    let name = program
        .rsplit(|byte| *byte == b'/')
        .next()
        .unwrap_or_default();
    SHELLS.iter().any(|shell| name == shell.as_bytes()) && arguments.next() == Some(&b"-c"[..])
}

/// Il `PPid` di un documento `/proc/<pid>/status`.
#[cfg(any(target_os = "linux", test))]
fn parent_in_status(status: &str) -> Option<u32> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("PPid:"))
        .and_then(|value| value.trim().parse().ok())
}

/// Vero se `pid` appartiene ancora a un processo.
///
/// `kill` con il segnale 0 non invia nulla: riesce se il processo esiste,
/// fallisce con `ESRCH` se non esiste e con `EPERM` se esiste ma appartiene a
/// un altro account. Solo `ESRCH` dice che il processo non c'è: un errore di
/// permesso vale come «vivo», perché l'assenza non si deduce da altro. Un
/// processo terminato che il padre non ha ancora raccolto risulta ancora
/// vivo finché resta uno zombie.
#[cfg(unix)]
pub(crate) fn process_alive(pid: u32) -> bool {
    // Un PID non positivo selezionerebbe un gruppo di processi e l'1 è init:
    // nessuno dei due è il processo di una sessione.
    let Some(pid) = i32::try_from(pid).ok().filter(|pid| *pid > 1) else {
        return false;
    };
    // SAFETY: `kill` legge soltanto i due argomenti per valore; con il segnale
    // 0 non consegna nulla e non richiede alcun permesso. `pid` è maggiore
    // di 1, quindi indica un solo processo e mai un gruppo.
    let status = unsafe { kill(pid, 0) };
    status == 0 || io::Error::last_os_error().raw_os_error() != Some(ESRCH)
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn getpeereid(fd: std::ffi::c_int, euid: *mut u32, egid: *mut u32) -> std::ffi::c_int;
}

#[cfg(target_os = "linux")]
unsafe extern "C" {
    fn getsockopt(
        fd: std::ffi::c_int,
        level: std::ffi::c_int,
        name: std::ffi::c_int,
        value: *mut std::ffi::c_void,
        length: *mut u32,
    ) -> std::ffi::c_int;
}

#[cfg(unix)]
unsafe extern "C" {
    fn geteuid() -> u32;
    fn getppid() -> std::ffi::c_int;
    fn kill(pid: std::ffi::c_int, signal: std::ffi::c_int) -> std::ffi::c_int;
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Contatore dei socket di prova: i test girano in parallelo nello stesso
    /// processo e l'orologio, che su macOS avanza a microsecondi, da solo non
    /// distingue due nomi.
    static SOCKETS: AtomicU64 = AtomicU64::new(0);

    fn temp_socket() -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "totum-acp-native-{}-{}-{}",
            std::process::id(),
            SOCKETS.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).expect("directory di prova");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("0700");
        dir
    }

    #[test]
    fn the_account_of_a_local_peer_is_the_current_one() {
        let dir = temp_socket();
        let path = dir.join("h.sock");
        let listener = UnixListener::bind(&path).expect("socket");
        let client = UnixStream::connect(&path).expect("connessione");
        let (server, _) = listener.accept().expect("accettazione");
        assert_eq!(peer_uid(&server).expect("uid del peer"), euid());
        assert_eq!(peer_uid(&client).expect("uid del peer"), euid());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_parent_pid_is_a_live_process() {
        let parent = parent_pid();
        assert!(parent > 1);
        assert_ne!(parent, std::process::id());
        assert!(process_alive(parent));
        assert!(process_alive(std::process::id()));
    }

    #[test]
    fn a_shell_given_a_command_is_climbed_to_its_caller() {
        // Le righe di comando di `/proc` di una shell con un comando.
        for line in [
            &b"sh\0-c\0'totum-gemini-hook' --socket '/t/h.sock'\0"[..],
            &b"/bin/sh\0-c\0totum-gemini-hook --socket /t/h.sock\0"[..],
            &b"/bin/dash\0-c\0totum-gemini-hook --socket /t/h.sock; true\0"[..],
            &b"bash\0-c\0hook\0"[..],
        ] {
            assert!(runs_a_command(line), "{}", String::from_utf8_lossy(line));
        }
        // Tutto il resto no: una riga vuota, una shell senza comandi o con
        // uno script, un altro programma con `-c`, l'hook stesso.
        for line in [
            &b""[..],
            &b"\0\0"[..],
            &b"sh\0"[..],
            &b"sh\0/t/script.sh\0"[..],
            &b"/bin/zsh\0-l\0"[..],
            &b"node\0-c\0hook\0"[..],
            &b"totum-gemini-hook\0--socket\0/t/h.sock\0"[..],
        ] {
            assert!(!runs_a_command(line), "{}", String::from_utf8_lossy(line));
        }
        // Il padre, dal documento `status` di `/proc`.
        let status = "Name:\tsh\nUmask:\t0022\nState:\tS (sleeping)\nPid:\t4242\nPPid:\t4177\n";
        assert_eq!(parent_in_status(status), Some(4177));
        assert_eq!(parent_in_status("Name:\tsh\n"), None);
        assert_eq!(parent_in_status("PPid:\tnot a number\n"), None);
        // La risalita: le shell con un comando si scavalcano, in catena, e
        // ci si ferma al primo processo che non lo è.
        let parents = |pid: u32| match pid {
            10 => Some(11),
            11 => Some(12),
            _ => None,
        };
        assert_eq!(session_ancestor(10, parents), 12);
        assert_eq!(session_ancestor(12, parents), 12);
        assert_eq!(session_ancestor(99, parents), 99);
        // Una catena senza fine, o che torna su se stessa, si chiude.
        assert_eq!(
            session_ancestor(10, |pid| Some(pid + 1)),
            10 + MAX_ANCESTORS as u32
        );
        assert_eq!(session_ancestor(10, |_| Some(10)), 10);
    }

    #[test]
    fn the_session_process_is_a_live_process() {
        // Chi ha avviato questa prova non è una shell con un comando, oppure
        // lo si scavalca: in entrambi i casi resta un processo vivo.
        let pid = session_pid();
        assert!(pid > 1);
        assert!(process_alive(pid));
    }

    #[test]
    fn only_a_missing_process_is_dead() {
        // Un figlio già terminato e raccolto: il suo PID non esiste più. Il
        // riutilizzo dello stesso PID prima della verifica è praticamente
        // impossibile.
        let mut child = std::process::Command::new("true")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("processo breve");
        let pid = child.id();
        child.wait().expect("attesa");
        assert!(!process_alive(pid));
        // PID che non selezionano mai un processo: 0, 1 e oltre `i32`.
        assert!(!process_alive(0));
        assert!(!process_alive(1));
        assert!(!process_alive(u32::MAX));
        // Un processo vivo, in ogni caso: quello corrente.
        assert!(process_alive(std::process::id()));
    }
}
