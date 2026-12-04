//! Listener amministrativo su named pipe: una richiesta e una risposta per
//! connessione, fino a [`MAX_CONNECTIONS`] istanze.
//!
//! Il prefisso di lunghezza viene letto prima dell'impersonazione, perché
//! `ImpersonateNamedPipeClient` richiede un messaggio già letto e il corpo non
//! deve essere allocato prima della verifica dell'account. `RevertToSelf` è
//! chiamato in ogni caso. Un client di un altro account, un'impersonazione
//! fallita o un frame malformato chiudono soltanto quella connessione.

use std::convert::Infallible;
use std::ffi::{OsStr, OsString};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use totum_contract::{AdminMessage, Body, Message, decode, encode};
use windows_sys::Win32::Security::{RevertToSelf, TOKEN_QUERY};
use windows_sys::Win32::System::Pipes::ImpersonateNamedPipeClient;
use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};

use crate::admin::status::Status;
use crate::admin::{EXCHANGE_TIMEOUT, MAX_CONNECTIONS};
use crate::identity;
use crate::platform;

use super::AdminError;
use super::name;
use super::pipe::{self, Pipe};
use super::security::PipeSecurity;

/// Endpoint in ascolto. Trattiene la prima istanza fino a [`Self::serve`].
#[derive(Debug)]
pub struct Listener {
    name: OsString,
    path: PathBuf,
    sid: String,
    first: Mutex<Option<Pipe>>,
    security: PipeSecurity,
    status: Status,
}

impl Listener {
    /// Crea la prima istanza della pipe derivata dal SID dell'account.
    ///
    /// La radice non è usata: su Windows il nome è globale per account e non
    /// esiste una voce nella radice di stato. Un nome già occupato produce
    /// [`AdminError::PipeOccupied`] senza rimozione né terminazione.
    pub(crate) fn bind(
        _root: &platform::SharedRoot,
        identity: &identity::Identity,
    ) -> Result<Self, AdminError> {
        let sid = platform::current_user_sid().map_err(AdminError::Platform)?;
        let name = name::pipe_name(&sid)?;
        let path = PathBuf::from(&name);
        let security = PipeSecurity::new(&sid)?;
        let first = Pipe::create(&name, true, &security.attributes()).map_err(|error| {
            if pipe::first_instance_error(&error) {
                AdminError::PipeOccupied {
                    endpoint: path.clone(),
                }
            } else {
                AdminError::PipeCreate {
                    endpoint: path.clone(),
                    detail: error.to_string(),
                }
            }
        })?;
        Ok(Self {
            name,
            path,
            sid,
            first: Mutex::new(Some(first)),
            security,
            status: Status::new(identity),
        })
    }

    /// Nome della pipe in ascolto.
    pub fn endpoint_path(&self) -> &Path {
        &self.path
    }

    /// Stato riportato ai client.
    pub fn status(&self) -> &Status {
        &self.status
    }

    /// Cella del riepilogo dell'hub residente, che lo stato riporta (M2.3).
    pub fn summary(&self) -> crate::resident::SummaryCell {
        self.status.summary()
    }

    /// Limite effettivo di connessioni servite contemporaneamente.
    pub fn max_connections(&self) -> usize {
        MAX_CONNECTIONS
    }

    /// Avvia le istanze e serve connessioni finché il processo vive.
    ///
    /// Non esiste un'uscita riuscita: la funzione diverge. Un errore di
    /// creazione di un'istanza o di avvio di un thread è restituito al
    /// chiamante, che non dichiara più una prontezza valida.
    pub fn serve(&self) -> Result<Infallible, AdminError> {
        let mut first = self
            .first
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        for index in 0..MAX_CONNECTIONS {
            let pipe = if index == 0 {
                first.take().ok_or_else(|| AdminError::PipeCreate {
                    endpoint: self.path.clone(),
                    detail: "prima istanza già consumata".to_owned(),
                })?
            } else {
                Pipe::create(OsStr::new(&self.name), false, &self.security.attributes()).map_err(
                    |error| AdminError::PipeCreate {
                        endpoint: self.path.clone(),
                        detail: error.to_string(),
                    },
                )?
            };
            let sid = self.sid.clone();
            let status = self.status.clone();
            thread::Builder::new()
                .name("totum-admin".to_owned())
                .spawn(move || worker(pipe, sid, status))
                .map_err(|error| AdminError::ThreadUnavailable {
                    detail: error.to_string(),
                })?;
        }
        loop {
            thread::park();
        }
    }
}

/// Ciclo di una singola istanza: attende, serve e si riconnette.
fn worker(pipe: Pipe, sid: String, status: Status) {
    loop {
        if let Err(error) = pipe.connect() {
            eprintln!("totum-daemon: attesa di connessione amministrativa fallita: {error}");
            pipe.disconnect();
            thread::sleep(Duration::from_millis(50));
            continue;
        }
        handle(&pipe, &sid, &status);
        pipe.disconnect();
    }
}

fn handle(pipe: &Pipe, sid: &str, status: &Status) {
    let deadline = Instant::now() + EXCHANGE_TIMEOUT;
    let Ok(length) = super::frame::read_header(pipe, deadline) else {
        return;
    };
    if let Err(error) = authenticate(pipe, sid) {
        eprintln!("totum-daemon: connessione amministrativa rifiutata: {error}");
        return;
    }
    let Ok(document) = super::frame::read_body(pipe, length, deadline) else {
        return;
    };
    let Ok(request) = decode(&document) else {
        return;
    };
    let Message { envelope, body } = request;
    let Body::Admin(AdminMessage::GetStatus(_)) = body else {
        return;
    };
    let Ok(response) = status.report(&envelope) else {
        return;
    };
    let Ok(text) = encode(&response) else {
        return;
    };
    let _ = super::frame::write_document(pipe, text.as_bytes(), deadline);
}

/// Impersona il client, ne legge il SID e revoca sempre l'impersonazione.
fn authenticate(pipe: &Pipe, expected: &str) -> Result<(), AdminError> {
    // SAFETY: l'handle è un'istanza connessa e un messaggio è già stato letto.
    if unsafe { ImpersonateNamedPipeClient(pipe.raw()) } == 0 {
        return Err(AdminError::PeerUnavailable {
            detail: format!("impersonazione del client fallita: {}", pipe::last_error()),
        });
    }
    let outcome = thread_token_user();
    // SAFETY: l'impersonazione va revocata in ogni esito, prima di proseguire.
    unsafe {
        RevertToSelf();
    }
    match outcome {
        Ok(actual) if actual == expected => Ok(()),
        Ok(actual) => Err(AdminError::ForeignClientSid {
            expected: expected.to_owned(),
            actual: Some(actual),
        }),
        Err(detail) => Err(AdminError::PeerUnavailable { detail }),
    }
}

fn thread_token_user() -> Result<String, String> {
    let mut token = ptr::null_mut();
    // SAFETY: il thread è impersonato; il token va chiuso dal guard.
    if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) } == 0 {
        return Err(format!(
            "token del client non disponibile: {}",
            pipe::last_error()
        ));
    }
    // SAFETY: il token è stato aperto sopra e non è usato altrove.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    platform::token_user_sid(token.as_raw_handle())
}
