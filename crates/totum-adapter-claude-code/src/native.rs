//! Primitive native dell'account e del processo: l'**unico** modulo con
//! codice `unsafe` del crate.
//!
//! Tre chiamate di libreria C, senza alternative sicure in `std` e senza
//! dipendenze oltre a quelle ammesse da ADR-025:
//!
//! - `peer_uid`: UID effettivo dell'altro estremo di un socket Unix, con
//!   `getpeereid` su macOS e `SO_PEERCRED` su Linux, come nel canale
//!   amministrativo del daemon (AD-015, AD-023 del repository pubblico);
//! - `euid`: UID effettivo del processo corrente, il termine di confronto;
//! - `parent_pid`: PID del processo padre, con cui l'hook attribuisce il
//!   segnale all'esecuzione di Claude Code che lo ha invocato.
//!
//! Ogni blocco `unsafe` ha un commento `SAFETY:`; il resto del crate vieta il
//! codice `unsafe` (`#![deny(unsafe_code)]` in `lib.rs` e negli eseguibili).

#![allow(unsafe_code)]

use std::io;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixStream;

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
pub(crate) fn euid() -> u32 {
    // SAFETY: `geteuid` non ha precondizioni, non legge né scrive memoria
    // del chiamante e non può fallire.
    unsafe { geteuid() }
}

/// PID del processo padre dell'hook: è il processo `claude` della sessione.
pub(crate) fn parent_pid() -> u32 {
    // SAFETY: `getppid` non ha precondizioni, non legge né scrive memoria
    // del chiamante e non può fallire; per un processo vivo il risultato è un
    // PID positivo, che `pid_t` (i32) rappresenta senza segno.
    unsafe { getppid() as u32 }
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

unsafe extern "C" {
    fn geteuid() -> u32;
    fn getppid() -> std::ffi::c_int;
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
compile_error!("l'adapter Claude Code supporta soltanto macOS e Linux");

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_socket() -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "tm4-unit-native-{}-{}",
            std::process::id(),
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
        let listener = std::os::unix::net::UnixListener::bind(&path).expect("socket");
        let client = UnixStream::connect(&path).expect("connessione");
        let (server, _) = listener.accept().expect("accettazione");
        assert_eq!(peer_uid(&server).expect("uid del peer"), euid());
        assert_eq!(peer_uid(&client).expect("uid del peer"), euid());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_parent_pid_is_a_live_process() {
        assert!(parent_pid() > 0);
        assert_ne!(parent_pid(), std::process::id());
    }
}
