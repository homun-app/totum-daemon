//! Handle di named pipe in modalità byte con I/O sovrapposto.
//!
//! Ogni lettura e scrittura usa `OVERLAPPED` e un evento di completamento; la
//! scadenza dello scambio è assoluta e, alla scadenza, `CancelIoEx` interrompe
//! l'operazione in sospeso prima di chiudere la connessione. L'attesa di una
//! nuova connessione è invece illimitata: non fa parte dello scambio.

use std::ffi::OsStr;
use std::io;
use std::mem::zeroed;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::time::Instant;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, GENERIC_READ,
    GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem as fs;
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

use super::AdminError;
use crate::admin::MAX_CONNECTIONS;

/// Handle di un'istanza della pipe.
#[derive(Debug)]
pub(super) struct Pipe {
    handle: OwnedHandle,
}

impl Pipe {
    /// Crea una nuova istanza, eventualmente come prima istanza del nome.
    pub(super) fn create(
        name: &OsStr,
        first: bool,
        security: &SECURITY_ATTRIBUTES,
    ) -> io::Result<Self> {
        let mut open_mode = fs::PIPE_ACCESS_DUPLEX | fs::FILE_FLAG_OVERLAPPED;
        if first {
            open_mode |= fs::FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let pipe_mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT;
        let name: Vec<u16> = name.encode_wide().chain(std::iter::once(0)).collect();
        // SAFETY: il nome è terminato da NUL e il descrittore resta valido per
        // la durata della chiamata.
        let raw = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                open_mode,
                pipe_mode,
                MAX_CONNECTIONS as u32,
                0,
                0,
                0,
                security,
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(last_error());
        }
        // SAFETY: l'handle è valido e non è usato altrove.
        Ok(Self {
            handle: unsafe { OwnedHandle::from_raw_handle(raw) },
        })
    }

    /// Apre il client sulla pipe esistente, senza impersonazione di delega.
    pub(super) fn open(name: &OsStr) -> io::Result<Self> {
        let name: Vec<u16> = name.encode_wide().chain(std::iter::once(0)).collect();
        let flags = fs::FILE_ATTRIBUTE_NORMAL
            | fs::FILE_FLAG_OVERLAPPED
            | fs::SECURITY_SQOS_PRESENT
            | fs::SECURITY_IDENTIFICATION;
        // SAFETY: il nome è terminato da NUL; l'handle è chiuso dal guard.
        let raw = unsafe {
            fs::CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null(),
                fs::OPEN_EXISTING,
                flags,
                ptr::null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(last_error());
        }
        // SAFETY: l'handle è valido e non è usato altrove.
        Ok(Self {
            handle: unsafe { OwnedHandle::from_raw_handle(raw) },
        })
    }

    pub(super) fn raw(&self) -> HANDLE {
        self.handle.as_raw_handle()
    }

    /// Attende una connessione sull'istanza. L'attesa non ha scadenza.
    pub(super) fn connect(&self) -> Result<(), AdminError> {
        let event = Event::new()?;
        let mut overlapped: OVERLAPPED = unsafe { zeroed() };
        overlapped.hEvent = event.0.as_raw_handle();
        // SAFETY: l'handle e l'OVERLAPPED sono validi per la chiamata.
        let started = unsafe { ConnectNamedPipe(self.raw(), &mut overlapped) };
        if started != 0 {
            return Ok(());
        }
        let error = last_error();
        match error.raw_os_error() {
            Some(code) if code == ERROR_PIPE_CONNECTED as i32 => return Ok(()),
            Some(code) if code == ERROR_IO_PENDING as i32 => {}
            Some(code) if code == ERROR_NO_DATA as i32 => {
                return Err(AdminError::Transport {
                    detail: "connessione chiusa prima dell'impersonazione".to_owned(),
                });
            }
            _ => {
                return Err(AdminError::Transport {
                    detail: format!("attesa di connessione fallita: {error}"),
                });
            }
        }
        // SAFETY: l'evento è valido e l'attesa è illimitata per scelta.
        let status = unsafe { WaitForSingleObject(event.0.as_raw_handle(), INFINITE) };
        if status != WAIT_OBJECT_0 {
            // SAFETY: l'operazione può essere in sospeso; va annullata e raccolta.
            unsafe {
                CancelIoEx(self.raw(), &overlapped);
            }
            return Err(AdminError::Transport {
                detail: "attesa di connessione interrotta".to_owned(),
            });
        }
        let mut transferred = 0u32;
        // SAFETY: l'evento segnala il completamento dell'OVERLAPPED.
        if unsafe { GetOverlappedResult(self.raw(), &overlapped, &mut transferred, 0) } == 0 {
            let error = last_error();
            if error.raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32) {
                return Ok(());
            }
            return Err(AdminError::Transport {
                detail: format!("connessione non completata: {error}"),
            });
        }
        Ok(())
    }

    pub(super) fn disconnect(&self) {
        // SAFETY: l'handle è valido; un errore non richiede riparazioni.
        unsafe {
            DisconnectNamedPipe(self.raw());
        }
    }

    pub(super) fn read_exact(
        &self,
        buffer: &mut [u8],
        deadline: Instant,
    ) -> Result<(), AdminError> {
        let mut filled = 0;
        while filled < buffer.len() {
            let read = self.overlapped_io(deadline, |overlapped| {
                let mut count = 0u32;
                // SAFETY: il buffer e l'OVERLAPPED sono validi per la chiamata.
                let started = unsafe {
                    fs::ReadFile(
                        self.raw(),
                        buffer[filled..].as_mut_ptr(),
                        (buffer.len() - filled) as u32,
                        &mut count,
                        overlapped,
                    )
                };
                if started == 0 {
                    let error = last_error();
                    if error.raw_os_error() == Some(ERROR_IO_PENDING as i32) {
                        return Ok(None);
                    }
                    return Err(error);
                }
                Ok(Some(count as usize))
            })?;
            if read == 0 {
                return Err(AdminError::TruncatedFrame);
            }
            filled += read;
        }
        Ok(())
    }

    pub(super) fn write_all(&self, buffer: &[u8], deadline: Instant) -> Result<(), AdminError> {
        let mut written = 0;
        while written < buffer.len() {
            let count = self.overlapped_io(deadline, |overlapped| {
                let mut count = 0u32;
                // SAFETY: il buffer e l'OVERLAPPED sono validi per la chiamata.
                let started = unsafe {
                    fs::WriteFile(
                        self.raw(),
                        buffer[written..].as_ptr(),
                        (buffer.len() - written) as u32,
                        &mut count,
                        overlapped,
                    )
                };
                if started == 0 {
                    let error = last_error();
                    if error.raw_os_error() == Some(ERROR_IO_PENDING as i32) {
                        return Ok(None);
                    }
                    return Err(error);
                }
                Ok(Some(count as usize))
            })?;
            if count == 0 {
                return Err(AdminError::Transport {
                    detail: "scrittura nulla sulla pipe".to_owned(),
                });
            }
            written += count;
        }
        Ok(())
    }

    /// Esegue un'operazione sovrapposta entro la scadenza e restituisce i byte.
    ///
    /// `operation` restituisce `Ok(None)` quando il completamento è in sospeso.
    fn overlapped_io(
        &self,
        deadline: Instant,
        operation: impl FnOnce(*mut OVERLAPPED) -> io::Result<Option<usize>>,
    ) -> Result<usize, AdminError> {
        let event = Event::new()?;
        let mut overlapped: OVERLAPPED = unsafe { zeroed() };
        overlapped.hEvent = event.0.as_raw_handle();
        let immediate = operation(&mut overlapped).map_err(transport)?;
        if let Some(count) = immediate {
            return Ok(count);
        }

        let now = Instant::now();
        if now >= deadline {
            cancel(self.raw(), &overlapped);
            return Err(super::timeout());
        }
        let remaining = (deadline - now).as_millis().min(u128::from(u32::MAX - 1)) as u32;
        // SAFETY: l'evento è valido; l'attesa è limitata al tempo residuo.
        let status = unsafe { WaitForSingleObject(event.0.as_raw_handle(), remaining) };
        if status == WAIT_TIMEOUT {
            cancel(self.raw(), &overlapped);
            return Err(super::timeout());
        }
        if status != WAIT_OBJECT_0 {
            cancel(self.raw(), &overlapped);
            return Err(AdminError::Transport {
                detail: format!("attesa dell'operazione fallita (stato {status})"),
            });
        }
        let mut transferred = 0u32;
        // SAFETY: l'evento segnala il completamento dell'OVERLAPPED.
        if unsafe { GetOverlappedResult(self.raw(), &overlapped, &mut transferred, 0) } == 0 {
            return Err(transport(last_error()));
        }
        Ok(transferred as usize)
    }
}

fn cancel(handle: HANDLE, overlapped: &OVERLAPPED) {
    // SAFETY: l'handle e l'OVERLAPPED sono validi; l'esito non cambia la
    // decisione di chiudere la connessione.
    unsafe {
        CancelIoEx(handle, overlapped);
        let mut ignored = 0u32;
        GetOverlappedResult(handle, overlapped, &mut ignored, 1);
    }
}

fn transport(error: io::Error) -> AdminError {
    AdminError::Transport {
        detail: error.to_string(),
    }
}

struct Event(OwnedHandle);

impl Event {
    fn new() -> Result<Self, AdminError> {
        // SAFETY: nessun nome e nessun attributo: evento manuale anonimo.
        let raw = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if raw.is_null() {
            return Err(transport(last_error()));
        }
        // SAFETY: l'handle è valido e non è usato altrove.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(raw) }))
    }
}

pub(super) fn last_error() -> io::Error {
    // SAFETY: GetLastError non ha precondizioni.
    io::Error::from_raw_os_error(unsafe { GetLastError() } as i32)
}

/// Diagnostica dell'occupazione del nome alla creazione della prima istanza.
///
/// Con `FILE_FLAG_FIRST_PIPE_INSTANCE` il nome già esistente produce
/// `ERROR_ACCESS_DENIED`, ma quando tutte le istanze del nome sono in uso la
/// creazione si ferma prima con `ERROR_PIPE_BUSY`: entrambi gli esiti dicono
/// che la pipe non è nostra e non autorizzano alcuna rimozione.
pub(super) fn first_instance_error(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(code)
            if code == ERROR_ACCESS_DENIED as i32
                || code == windows_sys::Win32::Foundation::ERROR_PIPE_BUSY as i32
    )
}
