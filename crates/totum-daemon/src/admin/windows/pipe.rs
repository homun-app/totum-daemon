//! Handle di named pipe in modalità byte con I/O sovrapposto.
//!
//! Ogni lettura e scrittura usa `OVERLAPPED` e un evento di completamento; la
//! scadenza è assoluta e, alla scadenza, `CancelIoEx` interrompe l'operazione
//! in sospeso prima che la funzione ritorni: buffer e struttura restano validi
//! fino al completamento, raccolto con `GetOverlappedResult`. L'attesa di una
//! nuova connessione è invece illimitata: non fa parte dello scambio.
//!
//! Le primitive sono comuni ai due endpoint del daemon, dal M3.3 (AD-033):
//! cambiano il nome della pipe e il limite delle istanze, non il codice. La
//! pipe amministrativa (D5.3) scambia una richiesta e una risposta entro una
//! scadenza complessiva; l'endpoint del controller tiene una connessione
//! aperta per ore, con un thread che legge e uno che scrive sullo stesso
//! handle. Per questo [`Pipe::read_lead`] attende il primo byte anche senza
//! scadenza e [`Pipe::shutdown`] chiude la connessione da un thread,
//! annullando le operazioni in attesa di qualunque thread sull'handle.
//!
//! Due thread possono usare lo stesso handle contemporaneamente, una lettura
//! e una scrittura, perché ogni operazione ha la propria struttura `OVERLAPPED`
//! e il proprio evento: su un handle sincrono Windows serializzerebbe le
//! operazioni e una lettura in attesa bloccherebbe la scrittura del battito.

use std::ffi::OsStr;
use std::io;
use std::mem::zeroed;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_NO_DATA,
    ERROR_OPERATION_ABORTED, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, GENERIC_READ,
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

/// Handle di un'istanza della pipe.
#[derive(Debug)]
pub(crate) struct Pipe {
    handle: OwnedHandle,
    /// Chiusura richiesta con [`Self::shutdown`] per la connessione in
    /// corso: nessuna operazione nuova viene iniziata e quelle in attesa sono
    /// annullate. Vale fino a [`Self::reopen`].
    shutdown: AtomicBool,
}

impl Pipe {
    /// Crea una nuova istanza del nome, eventualmente come prima istanza.
    ///
    /// `max_instances` è il tetto di istanze che il nome ammette: un client che
    /// le trova tutte connesse vede la pipe occupata. Ogni istanza del nome
    /// dichiara lo stesso tetto.
    pub(super) fn create(
        name: &OsStr,
        first: bool,
        security: &SECURITY_ATTRIBUTES,
        max_instances: usize,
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
                max_instances as u32,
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
            shutdown: AtomicBool::new(false),
        })
    }

    /// Apre il client sulla pipe esistente, senza impersonazione di delega.
    ///
    /// Vale per ogni client della CLI: `totum status` sull'endpoint
    /// amministrativo, `totum watch`, `decide` e `reply` su quello del
    /// controller.
    pub(crate) fn open(name: &OsStr) -> io::Result<Self> {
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
            shutdown: AtomicBool::new(false),
        })
    }

    pub(super) fn raw(&self) -> HANDLE {
        self.handle.as_raw_handle()
    }

    /// Attende una connessione sull'istanza. L'attesa non ha scadenza.
    pub(crate) fn connect(&self) -> Result<(), AdminError> {
        let event = Event::new().map_err(transport)?;
        // SAFETY: `OVERLAPPED` è una struttura di soli interi e puntori che
        // l'API inizialisce; zero è il valore richiesto prima dell'uso.
        let mut overlapped: OVERLAPPED = unsafe { zeroed() };
        overlapped.hEvent = event.raw();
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
                    detail: "connessione chiusa prima di essere servita".to_owned(),
                });
            }
            _ => {
                return Err(AdminError::Transport {
                    detail: format!("attesa di connessione fallita: {error}"),
                });
            }
        }
        // SAFETY: l'evento è valido e l'attesa è illimitata per scelta.
        let status = unsafe { WaitForSingleObject(event.raw(), INFINITE) };
        if status != WAIT_OBJECT_0 {
            // L'attesa è fallita: l'operazione va annullata e raccolta prima
            // che la struttura esca di ambito.
            let _ = settle(self.raw(), &overlapped);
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

    /// Scollega l'istanza dal client: l'handle resta aperto e attende una
    /// connessione nuova con [`Self::connect`].
    pub(crate) fn disconnect(&self) {
        // SAFETY: l'handle è valido; un errore non richiede riparazioni.
        unsafe {
            DisconnectNamedPipe(self.raw());
        }
    }

    /// Vero dopo [`Self::shutdown`], fino a [`Self::reopen`].
    pub(super) fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::Acquire)
    }

    /// Chiude la connessione da questo lato.
    ///
    /// Le operazioni in attesa sull'handle sono annullate anche quando un
    /// altro thread le ha iniziate: è ciò che interrompe la lettura senza
    /// scadenza del thread che legge quando il thread che scrive, o l'hub,
    /// chiude la connessione. L'istanza non torna in ascolto finché non passa
    /// da [`Self::disconnect`].
    pub(crate) fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
        // SAFETY: l'handle è valido. Un handle nullo come secondo argomento
        // annulla ogni operazione in sospeso di qualunque thread; i thread che
        // le hanno iniziate trattengono buffer e struttura finché non ne
        // raccolgono l'esito, quindi nessuna memoria muore prima del
        // completamento. L'esito dell'annullamento non cambia la decisione di
        // chiudere.
        unsafe {
            CancelIoEx(self.raw(), ptr::null());
        }
    }

    /// Prepara l'istanza a una nuova connessione dopo [`Self::disconnect`]: la
    /// chiusura richiesta per la connessione precedente non si estende alla
    /// successiva. Va chiamata quando nessun thread usa più l'istanza.
    pub(crate) fn reopen(&self) {
        self.shutdown.store(false, Ordering::Release);
    }

    /// Attende il primo byte di un frame: al più fino a `deadline`, per sempre
    /// senza, e in ogni caso fino alla chiusura richiesta con
    /// [`Self::shutdown`]. `None` quando scadenza o chiusura sono arrivati
    /// senza trasferire nulla; un byte letto è sempre restituito, anche se
    /// arriva nell'istante della scadenza.
    pub(super) fn read_lead(&self, deadline: Option<Instant>) -> io::Result<Option<u8>> {
        let mut byte = [0u8; 1];
        match self.overlapped(deadline, |overlapped| {
            issue_read(self.raw(), &mut byte, overlapped)
        })? {
            // Una lettura di un byte conclusa senza byte non ha un significato
            // per il chiamante: vale come nessun byte trasferito.
            Some(0) | None => Ok(None),
            Some(_) => Ok(Some(byte[0])),
        }
    }

    /// Legge esattamente il buffer entro la scadenza. Una connessione chiusa a
    /// metà è un frame troncato.
    pub(super) fn read_exact(
        &self,
        buffer: &mut [u8],
        deadline: Instant,
    ) -> Result<(), AdminError> {
        let mut filled = 0;
        while filled < buffer.len() {
            let read = self
                .overlapped(Some(deadline), |overlapped| {
                    issue_read(self.raw(), &mut buffer[filled..], overlapped)
                })
                .map_err(closed_or_transport)?;
            match read {
                Some(count) if count > 0 => filled += count,
                Some(_) => return Err(AdminError::TruncatedFrame),
                None if self.is_shutdown() => return Err(AdminError::TruncatedFrame),
                None => return Err(super::timeout()),
            }
        }
        Ok(())
    }

    /// Scrive l'intero buffer entro la scadenza.
    pub(super) fn write_all(&self, buffer: &[u8], deadline: Instant) -> Result<(), AdminError> {
        if self.is_shutdown() {
            return Err(closed());
        }
        let mut written = 0;
        while written < buffer.len() {
            let count = self
                .overlapped(Some(deadline), |overlapped| {
                    issue_write(self.raw(), &buffer[written..], overlapped)
                })
                .map_err(transport)?;
            match count {
                Some(0) => {
                    return Err(AdminError::Transport {
                        detail: "scrittura nulla sulla pipe".to_owned(),
                    });
                }
                Some(count) => written += count,
                None if self.is_shutdown() => return Err(closed()),
                None => return Err(super::timeout()),
            }
        }
        Ok(())
    }

    /// Esegue un'operazione sovrapposta e ne restituisce i byte trasferiti.
    ///
    /// `operation` inizia l'operazione e restituisce `Ok(None)` quando il
    /// completamento è in sospeso. Anche il ritorno `Ok(None)` di questa
    /// funzione arriva soltanto a operazione conclusa — completata, fallita o
    /// annullata e raccolta — così il chiamante può rilasciare buffer e
    /// struttura: è la scadenza passata o la chiusura richiesta senza che
    /// nulla fosse stato trasferito.
    fn overlapped(
        &self,
        deadline: Option<Instant>,
        operation: impl FnOnce(*mut OVERLAPPED) -> io::Result<Option<usize>>,
    ) -> io::Result<Option<usize>> {
        let event = Event::new()?;
        // SAFETY: `OVERLAPPED` è una struttura di soli interi e puntori che
        // l'API inizialisce; zero è il valore richiesto prima dell'uso.
        let mut overlapped: OVERLAPPED = unsafe { zeroed() };
        overlapped.hEvent = event.raw();
        if let Some(count) = operation(&mut overlapped)? {
            return Ok(Some(count));
        }
        // L'operazione è in sospeso. Una chiusura arrivata prima dell'attesa
        // va raccolta qui: dopo, l'annullamento di `shutdown` la interrompe.
        if self.is_shutdown() {
            return settle(self.raw(), &overlapped);
        }
        let wait = deadline.map_or(INFINITE, remaining);
        // SAFETY: l'evento è valido; l'attesa è al più il tempo residuo.
        let status = unsafe { WaitForSingleObject(event.raw(), wait) };
        match status {
            WAIT_OBJECT_0 => outcome(self.raw(), &overlapped),
            WAIT_TIMEOUT => settle(self.raw(), &overlapped),
            status => {
                settle(self.raw(), &overlapped)?;
                Err(io::Error::other(format!(
                    "attesa dell'operazione fallita (stato {status})"
                )))
            }
        }
    }
}

/// Avvia una lettura sovrapposta: `Ok(None)` quando resta in sospeso.
fn issue_read(
    handle: HANDLE,
    buffer: &mut [u8],
    overlapped: *mut OVERLAPPED,
) -> io::Result<Option<usize>> {
    let mut count = 0u32;
    // SAFETY: handle, buffer e OVERLAPPED sono validi e restano tali fino al
    // completamento, che il chiamante raccoglie prima di rilasciarli.
    let started = unsafe {
        fs::ReadFile(
            handle,
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            &mut count,
            overlapped,
        )
    };
    completion(started, count)
}

/// Avvia una scrittura sovrapposta: `Ok(None)` quando resta in sospeso.
fn issue_write(
    handle: HANDLE,
    buffer: &[u8],
    overlapped: *mut OVERLAPPED,
) -> io::Result<Option<usize>> {
    let mut count = 0u32;
    // SAFETY: handle, buffer e OVERLAPPED sono validi e restano tali fino al
    // completamento, che il chiamante raccoglie prima di rilasciarli.
    let started = unsafe {
        fs::WriteFile(
            handle,
            buffer.as_ptr(),
            buffer.len() as u32,
            &mut count,
            overlapped,
        )
    };
    completion(started, count)
}

fn completion(started: i32, count: u32) -> io::Result<Option<usize>> {
    if started == 0 {
        let error = last_error();
        return match error.raw_os_error() {
            Some(code) if code == ERROR_IO_PENDING as i32 => Ok(None),
            _ => Err(error),
        };
    }
    Ok(Some(count as usize))
}

/// Esito di un'operazione il cui evento si è segnato.
fn outcome(handle: HANDLE, overlapped: &OVERLAPPED) -> io::Result<Option<usize>> {
    let mut transferred = 0u32;
    // SAFETY: l'evento segnala il completamento dell'OVERLAPPED.
    if unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, 0) } == 0 {
        return Err(last_error());
    }
    Ok(Some(transferred as usize))
}

/// Annulla un'operazione in sospeso e ne raccoglie l'esito.
///
/// `CancelIoEx` fallisce senza conseguenze se l'operazione si è già conclusa:
/// l'attesa seguente restituisce comunque soltanto a completamento avvenuto.
/// Un'operazione annullata non ha trasferito nulla; una conclusa prima
/// dell'annullamento riporta il proprio esito, byte compresi.
fn settle(handle: HANDLE, overlapped: &OVERLAPPED) -> io::Result<Option<usize>> {
    // SAFETY: l'handle e l'OVERLAPPED sono validi; l'esito dell'annullamento
    // non cambia la decisione del chiamante.
    unsafe {
        CancelIoEx(handle, overlapped);
    }
    let mut transferred = 0u32;
    // SAFETY: l'evento e la struttura restano validi fino al ritorno, perché
    // l'ultimo argomento attende il completamento.
    if unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, 1) } == 0 {
        let error = last_error();
        return match error.raw_os_error() {
            Some(code) if code == ERROR_OPERATION_ABORTED as i32 => Ok(None),
            _ => Err(error),
        };
    }
    Ok(Some(transferred as usize))
}

/// Millisecondi che restano fino alla scadenza, zero se è già passata.
fn remaining(deadline: Instant) -> u32 {
    deadline
        .saturating_duration_since(Instant::now())
        .as_millis()
        .min(u128::from(u32::MAX - 1)) as u32
}

/// Vero per gli errori con cui Windows dice che l'altro capo della pipe non
/// c'è più: il client ha chiuso il suo handle, il server ha scollegato
/// l'istanza o l'ha chiusa, oppure l'operazione è stata annullata da
/// [`Pipe::shutdown`].
pub(super) fn is_closed(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(code)
            if code == ERROR_BROKEN_PIPE as i32
                || code == ERROR_NO_DATA as i32
                || code == ERROR_FILE_NOT_FOUND as i32
                || code == ERROR_PIPE_NOT_CONNECTED as i32
                || code == ERROR_OPERATION_ABORTED as i32
    )
}

fn closed() -> AdminError {
    AdminError::Transport {
        detail: "connessione chiusa".to_owned(),
    }
}

fn closed_or_transport(error: io::Error) -> AdminError {
    if is_closed(&error) {
        AdminError::TruncatedFrame
    } else {
        transport(error)
    }
}

fn transport(error: io::Error) -> AdminError {
    AdminError::Transport {
        detail: error.to_string(),
    }
}

struct Event(OwnedHandle);

impl Event {
    fn new() -> io::Result<Self> {
        // SAFETY: nessun nome e nessun attributo: evento manuale anonimo.
        let raw = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if raw.is_null() {
            return Err(last_error());
        }
        // SAFETY: l'handle è valido e non è usato altrove.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(raw) }))
    }

    fn raw(&self) -> HANDLE {
        self.0.as_raw_handle()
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
