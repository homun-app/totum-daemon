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
//! Dal D15 (AD-051) l'attesa di una connessione ha un'uscita:
//! [`Pipe::connect_or_stop`] attende il completamento dell'I/O sovrapposto
//! oppure un evento di risveglio ([`Wake`]), con cui l'arresto ordinato fa
//! smettere alle istanze di attendere senza una connessione a vuoto.
//!
//! Due thread possono usare lo stesso handle contemporaneamente, una lettura
//! e una scrittura, perché ogni operazione ha la propria struttura `OVERLAPPED`
//! e il proprio evento: su un handle sincrono Windows serializzerebbe le
//! operazioni e una lettura in attesa bloccherebbe la scrittura del battito.
//!
//! Ogni istanza riserva per ciascun senso [`BUFFER_BYTES`], un frame del limite
//! massimo del contratto: qualunque frame entra intero, non entra più di quanto
//! ne sta in uno del limite massimo, e quanto un consumatore che non legge può
//! ricevere prima che una scrittura si blocchi non dipende dalla dimensione
//! che il sistema sceglie per lo zero predefinito.
//!
//! Una scrittura conclude quando i suoi byte sono nel buffer dell'istanza, non
//! quando l'altro capo li ha letti, e `DisconnectNamedPipe` scarta i dati non
//! letti: chi scrive e poi scollega l'istanza attende prima la chiusura
//! dell'altro capo (`frame::await_departure`), altrimenti la risposta scritta
//! con successo non arriva.

use std::ffi::OsStr;
use std::io;
use std::mem::zeroed;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use totum_contract::MAX_MESSAGE_BYTES;
use totum_contract::frame::HEADER_BYTES;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_NO_DATA,
    ERROR_OPERATION_ABORTED, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, GENERIC_READ,
    GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem as fs;
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
#[cfg(test)]
use windows_sys::Win32::System::Pipes::PeekNamedPipe;
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};

use super::AdminError;

/// Evento con cui il processo chiede alle istanze di smettere di attendere
/// connessioni (D15, AD-051).
///
/// È un evento manuale, senza nome e inizialmente non segnalato: una volta
/// segnalato ([`Wake::signal`]) resta segnalato, quindi ogni istanza lo rilegge
/// allo stesso modo, nell'attesa in corso o in una successiva. Ogni clone
/// condivide lo stesso handle.
#[derive(Debug, Clone)]
pub(crate) struct Wake(Arc<OwnedHandle>);

impl Wake {
    /// Crea l'evento, non segnalato.
    pub(crate) fn new() -> io::Result<Self> {
        // SAFETY: nessun nome e nessun attributo: evento manuale anonimo, non
        // segnalato; l'handle è chiuso dal guard.
        let raw = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if raw.is_null() {
            return Err(last_error());
        }
        // SAFETY: l'handle è valido e non è usato altrove.
        Ok(Self(Arc::new(unsafe { OwnedHandle::from_raw_handle(raw) })))
    }

    /// Segnala l'evento: da qui ogni istanza in attesa smette di attendere.
    pub(crate) fn signal(&self) -> io::Result<()> {
        // SAFETY: l'handle è un evento valido e resta aperto per tutta la vita
        // del clone; `SetEvent` non conserva l'handle dopo il ritorno.
        if unsafe { SetEvent(self.raw()) } == 0 {
            return Err(last_error());
        }
        Ok(())
    }

    fn raw(&self) -> HANDLE {
        self.0.as_raw_handle()
    }
}

/// Byte riservati a ciascun buffer di un'istanza, in uscita e in ingresso: un
/// frame del limite massimo del contratto, prefisso compreso.
///
/// Con lo zero predefinito la dimensione la sceglie il sistema, con la sua
/// versione e i suoi arrotondamenti, e con essa quanto un consumatore che non
/// legge riceve prima che una scrittura si blocchi. Fissata, qualunque frame del
/// contratto entra intero — una scrittura non attende mai spazio per un solo
/// frame — e nella pipe non entra più di quanto ne sta in uno del limite
/// massimo. Le dimensioni sono indicative: il sistema le arrotonda al confine
/// di allocazione successivo.
pub(super) const BUFFER_BYTES: u32 = (MAX_MESSAGE_BYTES + HEADER_BYTES) as u32;

/// Handle di un'istanza della pipe.
#[derive(Debug)]
pub(crate) struct Pipe {
    handle: OwnedHandle,
    /// Chiusura richiesta con [`Self::shutdown`] per la connessione in
    /// corso: nessuna operazione nuova viene iniziata e quelle in attesa sono
    /// annullate. Vale fino a [`Self::reopen`].
    shutdown: AtomicBool,
    /// Istanza ritirata con [`Self::retire`]: dopo la connessione in corso
    /// non ne serve altre.
    retired: AtomicBool,
}

impl Pipe {
    /// Crea una nuova istanza del nome, eventualmente come prima istanza.
    ///
    /// `max_instances` è il tetto di istanze che il nome ammette: un client che
    /// le trova tutte connesse vede la pipe occupata. Ogni istanza del nome
    /// dichiara lo stesso tetto e riserva [`BUFFER_BYTES`] per ciascun senso.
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
                BUFFER_BYTES,
                BUFFER_BYTES,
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
            retired: AtomicBool::new(false),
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
            retired: AtomicBool::new(false),
        })
    }

    pub(super) fn raw(&self) -> HANDLE {
        self.handle.as_raw_handle()
    }

    /// Attende una connessione sull'istanza. L'attesa non ha scadenza.
    ///
    /// Una connessione è riuscita soltanto se lo dice la chiamata o il suo
    /// completamento: un client che chiude la propria estremità prima che
    /// l'istanza lo serva non è una connessione, e l'errore fa sì che il
    /// chiamante scolleghi l'istanza prima di attendere di nuovo.
    pub(crate) fn connect(&self) -> Result<(), AdminError> {
        self.connect_or_stop(None).map(|connected| {
            debug_assert!(connected, "senza un risveglio l'attesa è illimitata");
        })
    }

    /// Attende una connessione sull'istanza, oppure di smettere.
    ///
    /// Con `wake` l'attesa è la prima fra due eventi: il completamento di
    /// `ConnectNamedPipe` — una connessione, restituita come `Ok(true)` — e la
    /// richiesta di risveglio dell'arresto ordinato (D15), con cui l'operazione
    /// in sospeso è annullata e raccolta e l'istanza non serve più: `Ok(false)`.
    /// Il risveglio è un evento a reset manuale: ogni istanza che lo rilegge,
    /// anche dopo la prima, trova la stessa richiesta. Senza `wake` l'attesa è
    /// illimitata come [`Self::connect`].
    ///
    /// L'I/O sovrapposto già usato dall'istanza è ciò che rende possibile
    /// l'uscita: l'attesa dell'evento di completamento diventa l'attesa di due
    /// handle, e `CancelIoEx` interrompe un'attesa di connessione che altrimenti
    /// non avrebbe fine. Nessuna connessione a vuoto verso la propria pipe è
    /// necessaria, e un client che si collega durante l'arresto è rifiutato.
    pub(crate) fn connect_or_stop(&self, wake: Option<&Wake>) -> Result<bool, AdminError> {
        let event = Event::new().map_err(transport)?;
        // SAFETY: `OVERLAPPED` è una struttura di soli interi e puntori che
        // l'API inizialisce; zero è il valore richiesto prima dell'uso.
        let mut overlapped: OVERLAPPED = unsafe { zeroed() };
        overlapped.hEvent = event.raw();
        // SAFETY: l'handle e l'OVERLAPPED sono validi per la chiamata.
        let started = unsafe { ConnectNamedPipe(self.raw(), &mut overlapped) };
        if started != 0 {
            return Ok(true);
        }
        let error = last_error();
        match error.raw_os_error() {
            // Un client si è collegato fra la creazione dell'istanza e questa
            // chiamata: la connessione è buona.
            Some(code) if code == ERROR_PIPE_CONNECTED as i32 => return Ok(true),
            Some(code) if code == ERROR_IO_PENDING as i32 => {}
            Some(code) if code == ERROR_NO_DATA as i32 => {
                return Err(closed_before_served());
            }
            _ => {
                return Err(AdminError::Transport {
                    detail: format!("attesa di connessione fallita: {error}"),
                });
            }
        }
        // L'operazione è in sospeso. Con il risveglio si attende il primo fra
        // il suo completamento e la richiesta di smettere: se entrambi si
        // segnalano insieme vince il completamento, che ha l'indice più basso,
        // e la connessione è servita.
        //
        // SAFETY: gli handle sono validi per tutta l'attesa, che è illimitata
        // per scelta; il secondo è letto soltanto con due handle.
        let status = match wake {
            Some(wake) => unsafe {
                WaitForMultipleObjects(2, [event.raw(), wake.raw()].as_ptr(), 0, INFINITE)
            },
            None => unsafe { WaitForSingleObject(event.raw(), INFINITE) },
        };
        if wake.is_some() && status == WAIT_OBJECT_0 + 1 {
            // La richiesta di smettere è arrivata: l'operazione in sospeso è
            // annullata e raccolta prima che la struttura esca di ambito.
            let _ = settle(self.raw(), &overlapped);
            return Ok(false);
        }
        if status != WAIT_OBJECT_0 {
            // L'attesa è fallita: l'operazione va annullata e raccolta prima
            // che la struttura esca di ambito.
            let _ = settle(self.raw(), &overlapped);
            return Err(AdminError::Transport {
                detail: "attesa di connessione interrotta".to_owned(),
            });
        }
        // L'evento segnala il completamento, non la riuscita: l'esito
        // dell'operazione si raccoglie con `GetOverlappedResult`.
        connect_completed(outcome(self.raw(), &overlapped)).map(|()| true)
    }

    /// Scollega l'istanza dal client: l'handle resta aperto e attende una
    /// connessione nuova con [`Self::connect`].
    ///
    /// **I dati scritti e non ancora letti dal client sono scartati**: è il
    /// comportamento documentato di `DisconnectNamedPipe`. Dopo una scrittura
    /// riuscita si attende la chiusura del client con `frame::await_departure`
    /// prima di chiamarla, nei limiti di tempo dello scambio.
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

    /// Ritira l'istanza: dopo la connessione in corso non ne servirà altre.
    ///
    /// Lo imposta la verifica del client quando la revoca dell'impersonazione
    /// fallisce: il thread che serve l'istanza resta nel contesto del client e
    /// non deve proseguire. Chi serve l'istanza chiude la connessione in corso
    /// e termina il proprio thread non appena lo legge; con il thread finisce
    /// anche l'impersonazione, e l'istanza sparisce con il suo handle. Il nome
    /// conserva le altre istanze.
    pub(crate) fn retire(&self) {
        self.retired.store(true, Ordering::Release);
    }

    /// Vero dopo [`Self::retire`].
    pub(crate) fn is_retired(&self) -> bool {
        self.retired.load(Ordering::Acquire)
    }

    /// Byte che l'altro capo ha scritto e questo non ha ancora letto; `None`
    /// se l'istanza non è più connessa all'altro capo. Per le prove: osserva
    /// la pipe senza leggere un byte, così un client può attendere la chiusura
    /// senza liberare il buffer della pipe.
    #[cfg(test)]
    pub(crate) fn pending_bytes(&self) -> Option<u32> {
        let mut available = 0u32;
        // SAFETY: l'handle è valido finché `self` vive; nessun buffer è passato
        // e nulla viene consumato.
        let ok = unsafe {
            PeekNamedPipe(
                self.raw(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                &mut available,
                ptr::null_mut(),
            )
        };
        (ok != 0).then_some(available)
    }

    /// Vero se l'istanza è ancora connessa all'altro capo. Per le prove.
    #[cfg(test)]
    pub(crate) fn is_connected(&self) -> bool {
        self.pending_bytes().is_some()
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
    ///
    /// Torna quando i byte sono nella pipe — il buffer dell'istanza ne tiene
    /// fino a [`BUFFER_BYTES`] senza che nessuno legga —, non quando l'altro
    /// capo li ha letti.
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
        // L'operazione è in sospeso e la bandiera di chiusura si rilegge
        // **dopo** averla emessa. `shutdown` alza la bandiera e poi annulla
        // con `CancelIoEx` ogni operazione dell'handle, di qualunque thread:
        // se qui la bandiera è falsa, l'emissione è avvenuta prima di
        // quell'annullamento, che quindi la trova già in coda e la interrompe;
        // se è vera, l'annullamento può essere arrivato prima dell'emissione e
        // averla mancata, quindi la si annulla da qui. In entrambi i casi una
        // lettura senza scadenza non resta appesa dopo la chiusura.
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

/// Esito di un'attesa di connessione il cui evento si è segnato: soltanto
/// un'operazione completata è una connessione.
///
/// L'evento dice che il completamento c'è stato, non com'è andato, e l'esito
/// si raccoglie con `GetOverlappedResult`: un'istanza il cui client ha chiuso
/// prima di essere servita — `ERROR_NO_DATA`, `ERROR_PIPE_NOT_CONNECTED` — è un
/// errore, come qualunque altro esito che non sia un completamento riuscito.
/// `ERROR_PIPE_CONNECTED` vale come connessione soltanto quando lo restituisce
/// la chiamata, non il suo completamento.
fn connect_completed(result: io::Result<Option<usize>>) -> Result<(), AdminError> {
    match result {
        Ok(Some(_)) => Ok(()),
        Err(error) if is_closed(&error) => Err(closed_before_served()),
        Err(error) => Err(transport(error)),
        Ok(None) => Err(AdminError::Transport {
            detail: "connessione non completata".to_owned(),
        }),
    }
}

/// Il client ha chiuso la propria estremità prima che l'istanza lo servisse.
fn closed_before_served() -> AdminError {
    AdminError::Transport {
        detail: "connessione chiusa prima di essere servita".to_owned(),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_buffers_hold_one_frame_of_the_contract_limit() {
        assert_eq!(
            BUFFER_BYTES as usize,
            MAX_MESSAGE_BYTES + HEADER_BYTES,
            "un frame del limite massimo, prefisso compreso"
        );
    }

    /// L'evento dell'attesa di connessione dice che il completamento c'è
    /// stato, non com'è andato: sola un'operazione riuscita è una connessione.
    #[test]
    fn only_a_completed_connect_is_a_connection() {
        const CLOSED: &str =
            "errore di trasporto locale: connessione chiusa prima di essere servita";

        assert!(connect_completed(Ok(Some(0))).is_ok());

        // Un client che ha chiuso prima di essere servito non è una connessione.
        for code in [
            ERROR_NO_DATA,
            ERROR_PIPE_NOT_CONNECTED,
            ERROR_BROKEN_PIPE,
            ERROR_OPERATION_ABORTED,
        ] {
            let error = connect_completed(Err(io::Error::from_raw_os_error(code as i32)))
                .expect_err("un'istanza chiusa non è una connessione");
            assert_eq!(error.to_string(), CLOSED, "{error}");
        }

        // `ERROR_PIPE_CONNECTED` è una connessione soltanto quando lo
        // restituisce la chiamata; come esito del completamento è un errore
        // come gli altri, e non riceve la diagnosi della connessione riuscita.
        let other = connect_completed(Err(io::Error::from_raw_os_error(
            ERROR_PIPE_CONNECTED as i32,
        )))
        .expect_err("l'esito del completamento non è la chiamata");
        assert!(matches!(other, AdminError::Transport { .. }), "{other:?}");
        assert_ne!(other.to_string(), CLOSED);

        let uncompleted = connect_completed(Ok(None)).expect_err("nessun completamento");
        assert!(matches!(uncompleted, AdminError::Transport { .. }));
        assert_ne!(uncompleted.to_string(), CLOSED);
    }
}
