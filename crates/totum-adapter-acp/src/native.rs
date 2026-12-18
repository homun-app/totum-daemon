//! Primitive native dell'account e del processo: l'**unico** modulo con
//! codice `unsafe` del crate.
//!
//! Quattro chiamate di libreria C, senza alternative sicure in `std` e senza
//! dipendenze oltre a quelle ammesse da AD-056 e AD-057:
//!
//! - `peer_uid`: UID effettivo dell'altro estremo di un socket Unix, con
//!   `getpeereid` su macOS e `SO_PEERCRED` su Linux, come nel canale
//!   amministrativo del daemon (AD-015, AD-023) e nell'adapter di Claude Code;
//! - `euid`: UID effettivo del processo corrente, il termine di confronto;
//! - `parent_pid`: PID del processo padre, con cui l'hook attribuisce il
//!   segnale al processo `gemini` che lo ha invocato;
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

/// PID del processo padre dell'hook: è il processo `gemini` della sessione.
/// Gemini CLI esegue il comando dell'hook con `/bin/sh -c`, e la `sh` di
/// macOS e di Linux sostituisce se stessa con un comando semplice, quindi il
/// padre dell'hook è il processo `gemini` e non una shell intermedia.
#[cfg(unix)]
pub(crate) fn parent_pid() -> u32 {
    // SAFETY: `getppid` non ha precondizioni, non legge né scrive memoria
    // del chiamante e non può fallire; per un processo vivo il risultato è un
    // PID positivo, che `pid_t` (i32) rappresenta senza segno.
    unsafe { getppid() as u32 }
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
