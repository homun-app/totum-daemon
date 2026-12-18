//! Client della pipe amministrativa: scoperta in sola lettura e verifica del
//! processo server prima di inviare la richiesta.
//!
//! La DACL impedisce agli altri account di connettersi, ma non autentica il
//! server: la CLI legge PID, token e percorso immagine del processo dall'altra
//! parte e pretende il proprio SID e `totum-daemon.exe` accanto al binario in
//! esecuzione. Qualunque discrepanza produce [`AdminError::UnverifiedServer`],
//! mai una risposta valida.
//!
//! Dal M3.3 l'apertura della pipe, la classificazione dei suoi errori e la
//! verifica del processo server sono condivise con il client dell'endpoint del
//! controller ([`crate::controller`]), che le usa senza duplicarle.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::Instant;

use totum_contract::{AdminMessage, StatusReport};
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_PIPE_BUSY};
use windows_sys::Win32::Security::TOKEN_QUERY;
use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
use windows_sys::Win32::System::Threading::{
    OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};

use crate::admin::EXCHANGE_TIMEOUT;
use crate::admin::protocol::{
    interpret, interpret_pairing, interpret_shutdown, request, request_with, shutdown_request,
};
use crate::platform;

use super::AdminError;
use super::name;
use super::pipe::{self, Pipe};
use crate::admin::EndpointKind;

/// Nome della pipe, derivato dal SID del token senza creare nulla.
pub fn status_endpoint() -> Result<PathBuf, AdminError> {
    let sid = platform::current_user_sid().map_err(AdminError::Platform)?;
    Ok(PathBuf::from(name::pipe_name(EndpointKind::Admin, &sid)?))
}

/// Interroga il daemon dopo aver verificato il processo server.
pub fn query_status(endpoint: &Path) -> Result<StatusReport, AdminError> {
    let expected = expected_daemon_path()?;
    query_status_at(endpoint, &expected)
}

/// Percorso atteso del daemon: `totum-daemon.exe` accanto al binario `totum`.
///
/// Vale per ogni client della CLI: anche `watch`, `decide` e `reply`
/// pretendono che il processo server dell'endpoint del controller sia il
/// daemon installato accanto a loro.
pub(crate) fn expected_daemon_path() -> Result<PathBuf, AdminError> {
    let current = std::env::current_exe().map_err(|error| AdminError::UnverifiedServer {
        detail: format!("percorso del binario corrente non leggibile: {error}"),
    })?;
    let parent = current
        .parent()
        .ok_or_else(|| AdminError::UnverifiedServer {
            detail: format!(
                "il binario corrente non ha una directory: {}",
                current.display()
            ),
        })?;
    Ok(parent.join("totum-daemon.exe"))
}

/// Invia una richiesta della finestra di pairing alla pipe del daemon e
/// restituisce la risposta tipizzata, dopo aver verificato il processo server
/// con la stessa regola di `getStatus`.
pub fn pairing_exchange(body: AdminMessage) -> Result<AdminMessage, AdminError> {
    let endpoint = status_endpoint()?;
    let expected = expected_daemon_path()?;
    pairing_exchange_at(&endpoint, &expected, body)
}

/// Invia una richiesta sui controller (D14) — `listControllers` o
/// `revokeController` — al daemon in esecuzione e restituisce la risposta
/// tipizzata. Scoperta, verifica del server e correlazione sono quelle della
/// finestra di pairing; un `controllerError` è una risposta valida.
pub fn admin_exchange(body: AdminMessage) -> Result<AdminMessage, AdminError> {
    pairing_exchange(body)
}

/// Invia una richiesta di lettura del log (D16), `readLog`, al daemon in
/// esecuzione e restituisce la risposta tipizzata. Scoperta, verifica del
/// processo server e correlazione sono quelle della finestra di pairing; un
/// `logError` è una risposta valida e viene restituito al chiamante.
pub fn log_exchange(body: AdminMessage) -> Result<AdminMessage, AdminError> {
    pairing_exchange(body)
}

/// Chiede al daemon in esecuzione l'arresto ordinato (D15) e attende la
/// risposta `shutdownAccepted`.
///
/// Scoperta, verifica del processo server e correlazione sono quelle di
/// `getStatus`. `Ok(())` significa soltanto che la richiesta è stata accettata:
/// l'arresto procede nel daemon e la pipe smette di rispondere subito dopo.
pub fn request_shutdown(endpoint: &Path) -> Result<(), AdminError> {
    let expected = expected_daemon_path()?;
    let pipe = Pipe::open(endpoint.as_os_str())
        .map_err(|error| pipe_connect_error(EndpointKind::Admin, endpoint, &error))?;
    verify_server(&pipe, &expected)?;
    let request = shutdown_request()?;
    let text = totum_contract::encode(&request).map_err(AdminError::Encode)?;
    let deadline = Instant::now() + EXCHANGE_TIMEOUT;
    super::frame::write_document(&pipe, text.as_bytes(), deadline)?;
    let document = super::frame::read_document(&pipe, deadline)?;
    interpret_shutdown(&document, &request.envelope)
}

fn pairing_exchange_at(
    endpoint: &Path,
    expected_daemon: &Path,
    body: AdminMessage,
) -> Result<AdminMessage, AdminError> {
    let pipe = Pipe::open(endpoint.as_os_str())
        .map_err(|error| pipe_connect_error(EndpointKind::Admin, endpoint, &error))?;
    verify_server(&pipe, expected_daemon)?;
    let request = request_with(body)?;
    let text = totum_contract::encode(&request).map_err(AdminError::Encode)?;
    let deadline = Instant::now() + EXCHANGE_TIMEOUT;
    super::frame::write_document(&pipe, text.as_bytes(), deadline)?;
    let document = super::frame::read_document(&pipe, deadline)?;
    interpret_pairing(&document, &request.envelope)
}

/// Interroga la pipe con un percorso atteso iniettabile dalle prove.
pub(super) fn query_status_at(
    endpoint: &Path,
    expected_daemon: &Path,
) -> Result<StatusReport, AdminError> {
    let pipe = Pipe::open(endpoint.as_os_str())
        .map_err(|error| pipe_connect_error(EndpointKind::Admin, endpoint, &error))?;
    verify_server(&pipe, expected_daemon)?;
    let request = request()?;
    let text = totum_contract::encode(&request).map_err(AdminError::Encode)?;
    let deadline = Instant::now() + EXCHANGE_TIMEOUT;
    super::frame::write_document(&pipe, text.as_bytes(), deadline)?;
    let document = super::frame::read_document(&pipe, deadline)?;
    interpret(&document, &request.envelope)
}

/// Errore dell'apertura di una pipe da parte di un client, per la tipologia
/// di endpoint a cui la pipe appartiene.
///
/// Un nome che non esiste è un endpoint assente — il daemon non è in esecuzione
/// oppure, per il controller, `local-test` non è abilitato —; un nome le cui
/// istanze sono tutte connesse è una pipe occupata; ogni altro caso è un
/// errore di connessione con la diagnosi di sistema.
pub(crate) fn pipe_connect_error(
    kind: EndpointKind,
    endpoint: &Path,
    error: &std::io::Error,
) -> AdminError {
    match error.raw_os_error() {
        Some(code)
            if code == ERROR_FILE_NOT_FOUND as i32 || code == ERROR_PATH_NOT_FOUND as i32 =>
        {
            AdminError::EndpointAbsent {
                kind,
                endpoint: endpoint.to_path_buf(),
            }
        }
        Some(code) if code == ERROR_PIPE_BUSY as i32 => AdminError::Connect {
            endpoint: endpoint.to_path_buf(),
            detail: "tutte le istanze sono occupate".to_owned(),
        },
        _ => AdminError::Connect {
            endpoint: endpoint.to_path_buf(),
            detail: error.to_string(),
        },
    }
}

/// Verifica SID e percorso immagine del processo server.
///
/// Il PID è letto dall'istanza connessa con `GetNamedPipeServerProcessId`; fra
/// quella lettura e l'apertura del processo il PID potrebbe essere riassegnato,
/// ed è per questo che SID e percorso immagine restano obbligatori.
pub(crate) fn verify_server(pipe: &Pipe, expected_daemon: &Path) -> Result<(), AdminError> {
    let mut pid = 0u32;
    // SAFETY: l'handle è un'istanza connessa.
    if unsafe { GetNamedPipeServerProcessId(pipe.raw(), &mut pid) } == 0 || pid == 0 {
        return Err(AdminError::UnverifiedServer {
            detail: format!(
                "PID del processo server non disponibile: {}",
                pipe::last_error()
            ),
        });
    }

    // SAFETY: il PID è stato letto dalla pipe; l'handle va chiuso dal guard.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(AdminError::UnverifiedServer {
            detail: format!(
                "apertura del processo server {pid} fallita: {}",
                pipe::last_error()
            ),
        });
    }
    // SAFETY: l'handle è valido e non è usato altrove.
    let process = unsafe { OwnedHandle::from_raw_handle(process) };

    let actual = server_sid(&process)?;
    let own = platform::current_user_sid().map_err(AdminError::Platform)?;
    if actual != own {
        return Err(AdminError::UnverifiedServer {
            detail: format!("processo server del SID {actual}, atteso {own}"),
        });
    }

    let image = image_name(&process)?;
    if !same_image(&image, expected_daemon) {
        return Err(AdminError::UnverifiedServer {
            detail: format!(
                "percorso immagine del server {}, atteso {}",
                image.display(),
                expected_daemon.display()
            ),
        });
    }
    Ok(())
}

fn server_sid(process: &OwnedHandle) -> Result<String, AdminError> {
    let mut token = ptr::null_mut();
    // SAFETY: il processo è aperto con PROCESS_QUERY_LIMITED_INFORMATION.
    if unsafe { OpenProcessToken(process.as_raw_handle(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(AdminError::UnverifiedServer {
            detail: format!(
                "token del processo server non disponibile: {}",
                pipe::last_error()
            ),
        });
    }
    // SAFETY: il token è stato aperto sopra e non è usato altrove.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    platform::token_user_sid(token.as_raw_handle()).map_err(|detail| AdminError::UnverifiedServer {
        detail: format!("SID del processo server illeggibile: {detail}"),
    })
}

fn image_name(process: &OwnedHandle) -> Result<PathBuf, AdminError> {
    let mut buffer = vec![0u16; 32_768];
    let mut size = buffer.len() as u32;
    // SAFETY: il buffer ha la dimensione dichiarata e il processo è aperto.
    if unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, buffer.as_mut_ptr(), &mut size)
    } == 0
    {
        return Err(AdminError::UnverifiedServer {
            detail: format!(
                "percorso immagine del server non leggibile: {}",
                pipe::last_error()
            ),
        });
    }
    Ok(PathBuf::from(String::from_utf16_lossy(
        &buffer[..size as usize],
    )))
}

/// Confronto dei percorsi senza distinzione fra maiuscole e minuscole.
fn same_image(actual: &Path, expected: &Path) -> bool {
    actual.to_string_lossy().to_lowercase() == expected.to_string_lossy().to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_image_comparison_ignores_case() {
        let expected = Path::new(r"C:\Totum\totum-daemon.exe");
        assert!(same_image(
            Path::new(r"c:\totum\TOTUM-DAEMON.EXE"),
            expected
        ));
        assert!(!same_image(Path::new(r"C:\Totum\other.exe"), expected));
    }

    #[test]
    fn the_endpoint_is_the_pipe_name_for_the_current_sid() {
        let endpoint = status_endpoint().expect("SID del processo leggibile");
        let text = endpoint.display().to_string();
        assert!(
            text.starts_with(EndpointKind::Admin.pipe_prefix()),
            "{text}"
        );
        assert!(text.len() > EndpointKind::Admin.pipe_prefix().len());
    }

    #[test]
    fn the_expected_daemon_sits_beside_the_running_binary() {
        let expected = expected_daemon_path().expect("binario corrente");
        let current = std::env::current_exe().expect("percorso della prova");
        assert_eq!(
            expected,
            current
                .parent()
                .expect("directory")
                .join("totum-daemon.exe")
        );
    }

    #[test]
    fn connect_errors_distinguish_absence_and_busy_pipes() {
        let endpoint = Path::new(r"\\.\pipe\totum-prova");
        let absent = pipe_connect_error(
            EndpointKind::Controller,
            endpoint,
            &std::io::Error::from_raw_os_error(ERROR_FILE_NOT_FOUND as i32),
        );
        assert!(matches!(
            absent,
            AdminError::EndpointAbsent {
                kind: EndpointKind::Controller,
                ..
            }
        ));
        let busy = pipe_connect_error(
            EndpointKind::Controller,
            endpoint,
            &std::io::Error::from_raw_os_error(ERROR_PIPE_BUSY as i32),
        );
        assert!(matches!(busy, AdminError::Connect { .. }));
        let other = pipe_connect_error(
            EndpointKind::Controller,
            endpoint,
            &std::io::Error::from_raw_os_error(5),
        );
        assert!(matches!(other, AdminError::Connect { .. }));
    }
}
