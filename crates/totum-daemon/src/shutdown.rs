//! Arresto ordinato del processo residente (D15, AD-051).
//!
//! Un solo oggetto di processo, [`Shutdown`], rappresenta la richiesta di
//! arresto: è clonabile, ogni clone condivide lo stesso stato, e la prima
//! richiesta avvia la sequenza mentre le successive non la riavviano. Le
//! sorgenti sono tre — il messaggio `shutdown` del canale amministrativo su
//! tutti i sistemi, e SIGTERM, SIGINT e SIGHUP su macOS e Linux — e convergono
//! nello stesso percorso interno.
//!
//! - [`Shutdown::request`] registra la prima sorgente, scrive su standard
//!   error la riga di avvio dell'arresto e risveglia chi attende con
//!   [`Shutdown::wait`] o [`Shutdown::wait_timeout`]: sono i cicli di
//!   accettazione dei listener e il ciclo di supervisione dell'hub, che da lì
//!   escono senza attendere la fine di un sonno;
//! - la prima richiesta può essere osservata ([`Shutdown::observe`], D16): il
//!   log del daemon residente vi scrive `daemon.stop_requested`, e così il
//!   record precede quelli degli eventi che l'arresto stesso provoca;
//! - la scadenza complessiva è [`DEADLINE`] dall'istante della prima richiesta
//!   ed è garantita: la prima richiesta avvia anche un thread di guardia che,
//!   se l'arresto non è concluso allo scadere, scrive
//!   `totum-daemon: arresto non completato entro 10 secondi` ed esce con 1,
//!   qualunque cosa stiano facendo gli altri thread — un passo bloccato in un
//!   `join` o in un `wait` non può tenere vivo il processo. Chi esegue la
//!   sequenza legge la scadenza con [`Shutdown::deadline`], la rispetta in ogni
//!   attesa e, fra un passo e l'altro, la applica con
//!   [`Shutdown::enforce_deadline`]: è l'azione della guardia, eseguita una
//!   sola volta, e resta l'unica se il thread di guardia non è partito. Con
//!   [`Shutdown::complete`] la sequenza conclusa disarma la guardia;
//! - un errore in un passo non salta i passi successivi: [`Shutdown::fail`] lo
//!   riporta su standard error e rende l'uscita pari a 1, senza interrompere.
//!
//! Il modulo contiene anche, su macOS e Linux, le primitive dei segnali in
//! [`signals`]: nessun gestore asincrono, nessuna operazione in contesto di
//! segnale. I segnali sono bloccati con `pthread_sigmask` prima di creare
//! qualunque thread — così ogni thread li eredita bloccati — e un thread
//! dedicato li legge con `sigwait`. Le dichiarazioni verso la libreria C del
//! sistema sono minime e non aggiungono dipendenze, come `SO_PEERCRED` in D5.2.
//!
//! La sequenza dell'arresto — canale fermo, hub e journal chiusi sul thread
//! dell'hub, listener chiusi, `admin.sock` ed evidenza rimossi, stato
//! rilasciato, uscita — appartiene al binario, che possiede lo stato; qui sta
//! soltanto ciò che le parti condividono.

use std::fmt;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod signals;

/// Scadenza complessiva dell'arresto ordinato, dall'istante della prima
/// richiesta all'uscita.
pub const DEADLINE: Duration = Duration::from_secs(10);

/// Riga che dichiara l'arresto non completato entro la scadenza complessiva
/// `limit`: è quella della guardia ed è l'unica dell'uscita per scadenza.
pub fn expired_line(limit: Duration) -> String {
    format!(
        "totum-daemon: arresto non completato entro {} secondi",
        limit.as_secs()
    )
}

/// Uscita per scadenza superata: la riga su standard error e il codice 1. La
/// riga è scritta senza poter andare in panico — uno standard error chiuso
/// non deve lasciare vivo il processo — e l'uscita non ritorna.
fn exit_expired(limit: Duration) -> ! {
    let _ = writeln!(io::stderr().lock(), "{}", expired_line(limit));
    std::process::exit(1)
}

/// Sorgente di una richiesta di arresto ordinato.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    /// Il messaggio `shutdown` del canale amministrativo (tutti i sistemi).
    AdminChannel,
    /// SIGTERM, con cui `launchd` e `systemd` fermano un servizio.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Sigterm,
    /// SIGINT, l'interruzione dal terminale.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Sigint,
    /// SIGHUP, la chiusura del terminale.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Sighup,
}

impl Source {
    /// Nome della sorgente nella riga di avvio dell'arresto.
    pub const fn label(self) -> &'static str {
        match self {
            Self::AdminChannel => "canale amministrativo",
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Self::Sigterm => "SIGTERM",
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Self::Sigint => "SIGINT",
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Self::Sighup => "SIGHUP",
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

/// Azione della scadenza: riceve la scadenza complessiva. Nel daemon è
/// [`exit_expired`]; soltanto le prove la sostituiscono con un'azione
/// osservabile, che non fa uscire il processo.
type Expire = Arc<dyn Fn(Duration) + Send + Sync>;

/// [`Expire`] con un `Debug` che non entra nella chiusura.
struct OnExpire(Expire);

impl fmt::Debug for OnExpire {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("OnExpire(..)")
    }
}

/// Osservatore della prima richiesta (D16): una funzione che riceve la
/// sorgente, al più una volta. È preso dalla prima richiesta, quindi un
/// osservatore registrato dopo non viene mai chiamato.
type Observe = Arc<dyn Fn(Source) + Send + Sync>;

struct OnRequest(Mutex<Option<Observe>>);

impl fmt::Debug for OnRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OnRequest")
            .field(
                "armed",
                &self
                    .0
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .is_some(),
            )
            .finish()
    }
}

/// Stato condiviso fra chi richiede l'arresto, chi lo attende, chi lo esegue
/// e la guardia della scadenza.
#[derive(Debug)]
struct Shared {
    /// Vero dalla prima richiesta: è la lettura dei cicli che non hanno
    /// bisogno di altro.
    requested: AtomicBool,
    record: Mutex<Record>,
    /// Risveglia chi attende: i cicli dei listener, l'hub e la guardia.
    wake: Condvar,
    /// Osservatore della prima richiesta (D16), finché non arriva.
    observer: OnRequest,
    /// Scadenza complessiva, dall'istante della prima richiesta: nel daemon è
    /// [`DEADLINE`].
    limit: Duration,
    /// Azione della scadenza. Se c'è, la prima richiesta avvia la guardia e
    /// chi esegue la sequenza applica la scadenza fra un passo e l'altro;
    /// senza, la scadenza è soltanto letta.
    on_expire: Option<OnExpire>,
}

/// La prima richiesta e gli errori dei passi dell'arresto.
#[derive(Debug, Default)]
struct Record {
    source: Option<Source>,
    requested_at: Option<Instant>,
    /// L'arresto è concluso in tempo: la guardia non interviene più.
    completed: bool,
    /// La scadenza è dichiarata e l'azione è stata avviata: una sola volta,
    /// dalla guardia o dal thread che esegue la sequenza.
    expired: bool,
    failures: Vec<String>,
}

impl Record {
    /// Scadenza complessiva, `None` finché l'arresto non è chiesto.
    fn deadline(&self, limit: Duration) -> Option<Instant> {
        self.requested_at?.checked_add(limit)
    }

    /// Vero se la scadenza complessiva è passata.
    fn due(&self, limit: Duration) -> bool {
        self.deadline(limit)
            .is_some_and(|deadline| Instant::now() >= deadline)
    }
}

type Locked<'a> = std::sync::MutexGuard<'a, Record>;

/// Richiesta di arresto ordinato del processo: clonabile, con lo stato e il
/// meccanismo di risveglio condivisi fra tutti i clone.
#[derive(Clone, Debug)]
pub struct Shutdown(Arc<Shared>);

impl Default for Shutdown {
    fn default() -> Self {
        Self::new()
    }
}

impl Shutdown {
    /// Arresto non richiesto, con la scadenza complessiva [`DEADLINE`] e la
    /// guardia del processo: dalla prima richiesta, se l'arresto non è
    /// concluso allo scadere, il processo esce con 1.
    pub fn new() -> Self {
        Self::build(
            DEADLINE,
            Some(OnExpire(Arc::new(|limit| exit_expired(limit)))),
        )
    }

    fn build(limit: Duration, on_expire: Option<OnExpire>) -> Self {
        Self(Arc::new(Shared {
            requested: AtomicBool::new(false),
            record: Mutex::new(Record::default()),
            wake: Condvar::new(),
            observer: OnRequest(Mutex::new(None)),
            limit,
            on_expire,
        }))
    }

    fn lock(&self) -> Locked<'_> {
        self.0.record.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Richiede l'arresto. Vero se questa è la prima richiesta: sola quella
    /// fissa la sorgente, scrive la riga di avvio, avvia la sequenza e la
    /// guardia della scadenza; le successive non la riavviano e non cambiano
    /// la sorgente.
    pub fn request(&self, source: Source) -> bool {
        let mut record = self.lock();
        if record.source.is_some() {
            return false;
        }
        record.source = Some(source);
        record.requested_at = Some(Instant::now());
        self.0.requested.store(true, Ordering::Release);
        // Il risveglio avviene con il lock ancora tenuto: chi attende non
        // rileva il lock prima che la richiesta sia registrata.
        self.0.wake.notify_all();
        eprintln!(
            "totum-daemon: arresto ordinato richiesto ({})",
            source.label()
        );
        // L'osservatore della prima richiesta (D16) riceve la sorgente con la
        // richiesta già registrata e prima che i thread svegliati possano
        // agire: il suo record precede quelli degli eventi che l'arresto
        // provoca. È preso qui, sotto lo stesso lock di [`Self::observe`],
        // quindi una richiesta e un'osservazione in corsa si ordinano.
        let observer = self
            .0
            .observer
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(observer) = observer {
            observer(source);
        }
        drop(record);
        // La guardia parte a richiesta registrata, con il lock rilasciato:
        // trova già la scadenza da attendere.
        self.start_guard();
        true
    }

    /// Registra l'osservatore della prima richiesta (D16), chiamato al più
    /// una volta con la sorgente e mai dopo la seconda richiesta.
    ///
    /// Restituisce la sorgente se la richiesta era già arrivata: in quel caso
    /// l'osservatore non la vedrà e il chiamante ne tiene conto come crede.
    /// L'osservatore è chiamato con lo stato dell'arresto ancora bloccato,
    /// come l'azione della scadenza, e non deve leggere lo stesso `Shutdown`.
    pub fn observe(&self, observer: impl Fn(Source) + Send + Sync + 'static) -> Option<Source> {
        let record = self.lock();
        if let Some(source) = record.source {
            return Some(source);
        }
        *self
            .0
            .observer
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(observer));
        None
    }

    /// Avvia il thread di guardia. Ci arriva soltanto la prima richiesta —
    /// l'unica che registra una sorgente — e soltanto se c'è un'azione della
    /// scadenza da eseguire. Un thread che non parte non lascia l'arresto
    /// senza scadenza: chi esegue la sequenza la applica fra un passo e
    /// l'altro, e qui lo si dichiara.
    fn start_guard(&self) {
        if self.0.on_expire.is_none() {
            return;
        }
        let guard = self.clone();
        let spawned = thread::Builder::new()
            .name("totum-shutdown-guard".to_owned())
            .spawn(move || guard.watch());
        if let Err(error) = spawned {
            eprintln!(
                "totum-daemon: thread di guardia della scadenza di arresto non creato: {error}; la scadenza resta applicata fra un passo e l'altro dall'arresto ordinato"
            );
        }
    }

    /// Il thread di guardia: attende fino alla scadenza complessiva e, se
    /// l'arresto non è nel frattempo concluso, la applica.
    fn watch(&self) {
        let deadline = self
            .lock()
            .deadline(self.0.limit)
            .expect("la guardia segue una richiesta");
        let mut record = self.lock();
        // Un risveglio senza conclusione riprende l'attesa fino alla scadenza.
        while !record.completed && !record.expired {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            record = self
                .0
                .wake
                .wait_timeout(record, remaining)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        drop(record);
        self.enforce_deadline();
    }

    /// Vero dopo la prima richiesta.
    pub fn is_requested(&self) -> bool {
        self.0.requested.load(Ordering::Acquire)
    }

    /// Sorgente della prima richiesta, `None` finché l'arresto non è chiesto.
    pub fn source(&self) -> Option<Source> {
        self.lock().source
    }

    /// Scadenza complessiva, [`DEADLINE`] dopo l'istante della prima richiesta;
    /// `None` finché l'arresto non è chiesto.
    pub fn deadline(&self) -> Option<Instant> {
        self.lock().deadline(self.0.limit)
    }

    /// Vero se la scadenza complessiva è passata o la guardia l'ha già
    /// dichiarata. Senza una richiesta non lo è mai.
    pub fn expired(&self) -> bool {
        let record = self.lock();
        record.expired || record.due(self.0.limit)
    }

    /// Applica la scadenza complessiva: se è passata e l'arresto non è
    /// concluso, la dichiara ed esegue l'azione della scadenza — nel daemon la
    /// riga su standard error e l'uscita con 1, da cui non si torna. È la
    /// stessa azione della guardia, chiamata dal thread dell'arresto fra un
    /// passo e l'altro: viene eseguita una sola volta, dalla guardia o da chi
    /// la chiama per primo, ed è l'unica scadenza se il thread di guardia non
    /// è partito. Senza una richiesta, prima della scadenza o dopo che
    /// l'arresto è concluso non fa nulla.
    pub fn enforce_deadline(&self) {
        let mut record = self.lock();
        if record.completed || record.expired || !record.due(self.0.limit) {
            return;
        }
        record.expired = true;
        // L'azione è chiamata con lo stato ancora bloccato: chi arriva dopo
        // — la guardia o il thread dell'arresto — trova la scadenza già
        // dichiarata e la riga già scritta, e non le ripete. Per questo
        // l'azione non legge lo stesso `Shutdown`.
        if let Some(on_expire) = &self.0.on_expire {
            on_expire.0(self.0.limit);
        }
    }

    /// Conclude l'arresto ordinato e disarma la guardia: da qui la scadenza
    /// non fa più uscire il processo. Vero se l'arresto è concluso in tempo,
    /// o non era richiesto; falso se la scadenza è passata o è già stata
    /// dichiarata, e l'uscita resta quella della scadenza.
    pub fn complete(&self) -> bool {
        let mut record = self.lock();
        if record.completed {
            return true;
        }
        if record.expired || record.due(self.0.limit) {
            return false;
        }
        record.completed = true;
        // Una guardia ancora in attesa esce subito, invece che allo scadere.
        self.0.wake.notify_all();
        true
    }

    /// Attende la richiesta senza scadenza.
    pub fn wait(&self) {
        let mut record = self.lock();
        while record.source.is_none() {
            record = self
                .0
                .wake
                .wait(record)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Attende la richiesta per al più `timeout`. Vero se la richiesta è
    /// arrivata — anche prima dell'attesa —, falso se il tempo è scaduto senza.
    /// Un risveglio senza richiesta riprende l'attesa fino alla scadenza.
    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        let Some(deadline) = Instant::now().checked_add(timeout) else {
            self.wait();
            return true;
        };
        let mut record = self.lock();
        while record.source.is_none() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (guarded, _) = self
                .0
                .wake
                .wait_timeout(record, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            record = guarded;
        }
        true
    }

    /// Registra l'errore di un passo dell'arresto: lo riporta su standard
    /// error e rende l'uscita pari a 1. I passi successivi restano dovuti.
    pub fn fail(&self, step: &str, detail: impl fmt::Display) {
        eprintln!("totum-daemon: arresto ordinato: {step} fallito: {detail}");
        self.lock().failures.push(step.to_owned());
    }

    /// Vero se almeno un passo dell'arresto è fallito.
    pub fn failed(&self) -> bool {
        !self.lock().failures.is_empty()
    }
}

#[cfg(test)]
impl Shutdown {
    /// Come [`Shutdown::new`], senza guardia né azione della scadenza: per le
    /// prove della sola richiesta, che non devono avviare un processo di
    /// uscita entro [`DEADLINE`] nell'eseguibile delle prove.
    fn without_guard() -> Self {
        Self::build(DEADLINE, None)
    }

    /// Come [`Shutdown::new`], con la scadenza complessiva e l'azione della
    /// scadenza indicate: la scadenza iniettabile sta solo qui, mai nel
    /// binario. L'azione è chiamata con lo stato bloccato e non deve leggere
    /// lo stesso `Shutdown`.
    fn with_guard(limit: Duration, on_expire: impl Fn(Duration) + Send + Sync + 'static) -> Self {
        Self::build(limit, Some(OnExpire(Arc::new(on_expire))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::sync::mpsc::RecvTimeoutError;

    /// Sorgente valida su ogni piattaforma.
    const CHANNEL: Source = Source::AdminChannel;
    const REQUESTED: &str = "totum-daemon: arresto ordinato richiesto (canale amministrativo)\n";

    /// Con cui il figlio della prova della guardia si riconosce: la legge
    /// soltanto questa prova, mai il binario.
    const CHILD: &str = "TOTUM_SHUTDOWN_GUARD_TEST_CHILD";
    const CHILD_TEST: &str = "shutdown::tests::the_guard_ends_the_process_with_one_at_the_deadline";
    /// Scadenza del figlio: un secondo intero, perché la riga dichiara i
    /// secondi della scadenza.
    const CHILD_LIMIT: Duration = Duration::from_secs(1);

    /// Pazienza con cui una prova attende che il thread di guardia termini.
    const GUARD_PATIENCE: Duration = Duration::from_secs(5);

    /// Guardia di prova: la stessa macchina di [`Shutdown::new`] con la
    /// scadenza breve e, al posto dell'uscita, un canale su cui arriva la
    /// scadenza dichiarata.
    fn guarded(limit: Duration) -> (Shutdown, mpsc::Receiver<Duration>) {
        let (sent, seen) = mpsc::channel();
        let shutdown = Shutdown::with_guard(limit, move |limit| {
            let _ = sent.send(limit);
        });
        (shutdown, seen)
    }

    #[test]
    fn only_the_first_request_starts_the_shutdown() {
        let shutdown = Shutdown::without_guard();
        assert!(!shutdown.is_requested());
        assert_eq!(shutdown.source(), None);
        assert!(!shutdown.failed());
        assert!(!shutdown.expired(), "senza richiesta non c'è scadenza");

        assert!(shutdown.request(CHANNEL));
        assert!(shutdown.is_requested());
        assert_eq!(shutdown.source(), Some(CHANNEL));
        assert!(shutdown.deadline().is_some());

        // Le successive non la riavviano e non cambiano la sorgente.
        for _ in 0..3 {
            assert!(!shutdown.request(CHANNEL));
        }
        assert_eq!(shutdown.source(), Some(CHANNEL));
    }

    /// Il costruttore del daemon porta la scadenza dichiarata e nasce senza
    /// richiesta: finché non ne arriva una, non c'è nulla da applicare.
    #[test]
    fn the_default_shutdown_is_idle_and_carries_the_declared_deadline() {
        let shutdown = Shutdown::new();
        assert_eq!(
            format!("{shutdown:?}"),
            format!("{:?}", Shutdown::default())
        );
        assert!(!shutdown.is_requested());
        assert_eq!(shutdown.source(), None);
        assert_eq!(shutdown.deadline(), None);
        assert!(!shutdown.expired());
        assert!(
            shutdown.complete(),
            "senza una richiesta non c'è nulla da concludere"
        );
        shutdown.enforce_deadline();
        assert!(!shutdown.expired());
        assert_eq!(
            expired_line(DEADLINE),
            "totum-daemon: arresto non completato entro 10 secondi"
        );
    }

    #[test]
    fn every_clone_shares_the_request() {
        let shutdown = Shutdown::without_guard();
        let clone = shutdown.clone();
        assert!(clone.request(CHANNEL));
        assert!(shutdown.is_requested());
        assert_eq!(shutdown.source(), Some(CHANNEL));
        assert!(shutdown.wait_timeout(Duration::ZERO));
        assert!(shutdown.wait_timeout(Duration::MAX));
    }

    #[test]
    fn a_wait_times_out_until_a_request_arrives() {
        let shutdown = Shutdown::without_guard();
        let began = Instant::now();
        assert!(!shutdown.wait_timeout(Duration::ZERO), "nessuna attesa");
        assert!(!shutdown.wait_timeout(Duration::from_millis(80)));
        assert!(
            began.elapsed() >= Duration::from_millis(80),
            "l'attesa dura fino alla scadenza: {:?}",
            began.elapsed()
        );

        // La richiesta risveglia chi attende, senza scadenza.
        let (sent, arrived) = mpsc::channel();
        let waiter = shutdown.clone();
        let waiting = std::thread::spawn(move || {
            sent.send(()).expect("via");
            waiter.wait();
        });
        arrived
            .recv_timeout(Duration::from_secs(5))
            .expect("il thread è in attesa");
        shutdown.request(CHANNEL);
        waiting.join().expect("la richiesta risveglia chi attende");
    }

    #[test]
    fn a_wait_without_a_deadline_ends_only_after_a_request() {
        let shutdown = Shutdown::without_guard();
        let (sent, arrived) = mpsc::channel();
        let waiter = shutdown.clone();
        let waiting = std::thread::spawn(move || {
            sent.send(()).expect("via");
            waiter.wait();
        });
        arrived
            .recv_timeout(Duration::from_secs(5))
            .expect("il thread è in attesa");
        assert!(
            !waiting.is_finished(),
            "senza richiesta chi attende senza scadenza resta in attesa"
        );
        shutdown.request(CHANNEL);
        waiting.join().expect("la richiesta risveglia chi attende");
    }

    #[test]
    fn a_failed_step_keeps_the_exit_at_one() {
        let shutdown = Shutdown::without_guard();
        assert!(!shutdown.failed());
        shutdown.fail("passo di prova", "dettaglio di prova");
        assert!(shutdown.failed());
        shutdown.fail("altro passo", 42);
        assert!(shutdown.failed());
    }

    /// La prima richiesta è osservata una sola volta e con la sua sorgente
    /// (D16): è il log del residente che scrive `daemon.stop_requested`. Un
    /// osservatore registrato quando la richiesta era già arrivata non la
    /// vedrà e riceve invece la sorgente già fissata.
    #[test]
    fn the_first_request_is_observed_once_by_an_observer_registered_before_it() {
        let shutdown = Shutdown::without_guard();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        assert_eq!(
            shutdown.observe(move |source| {
                sink.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(source)
            }),
            None
        );

        assert!(shutdown.request(CHANNEL));
        shutdown.request(CHANNEL);
        shutdown.request(CHANNEL);
        assert_eq!(
            *seen.lock().unwrap_or_else(PoisonError::into_inner),
            [CHANNEL]
        );

        // Troppo tardi: la sorgente è già fissata e l'osservatore non è
        // chiamato.
        let late = Shutdown::without_guard();
        assert!(late.request(CHANNEL));
        assert_eq!(
            late.observe(|_| panic!("un osservatore in ritardo non è chiamato")),
            Some(CHANNEL)
        );
        // Le richieste successive non la riavviano e non chiamano l'osservatore.
        assert!(!late.request(CHANNEL));
    }

    #[test]
    fn the_deadline_is_measured_from_the_first_request() {
        let shutdown = Shutdown::without_guard();
        shutdown.request(CHANNEL);
        let deadline = shutdown.deadline().expect("scadenza");
        assert!(!shutdown.expired(), "la scadenza non è ancora passata");
        assert!(deadline > Instant::now());
        assert!(deadline <= Instant::now() + DEADLINE);
        // La scadenza non si muove con il passare del tempo.
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(shutdown.deadline(), Some(deadline));
    }

    // --- la guardia della scadenza ---------------------------------------------

    /// Un arresto che non si conclude è interrotto dalla guardia allo scadere
    /// della scadenza, non prima: nessun passo della sequenza è ancora in
    /// corso in questo thread, e la guardia non lo aspetta.
    #[test]
    fn the_guard_acts_at_the_deadline_when_the_shutdown_never_completes() {
        let limit = Duration::from_millis(150);
        let (shutdown, expired) = guarded(limit);
        let began = Instant::now();
        assert!(shutdown.request(CHANNEL));
        let declared = expired
            .recv_timeout(Duration::from_secs(5))
            .expect("la guardia applica la scadenza");
        assert_eq!(declared, limit, "l'azione riceve la scadenza complessiva");
        assert!(
            began.elapsed() >= limit,
            "non prima della scadenza: {:?}",
            began.elapsed()
        );
        assert!(shutdown.expired());
        assert!(
            !shutdown.complete(),
            "dopo la scadenza l'arresto non si conclude"
        );
    }

    /// Un arresto concluso in tempo disarma la guardia: da lì non interviene
    /// più, né dalla guardia né da chi applica la scadenza.
    ///
    /// La scadenza è larga — due secondi, non i cento millisecondi della
    /// prima versione, superati da un runner Windows carico nel run
    /// 50051343191 — perché fra la richiesta e la conclusione stanno la
    /// scrittura su standard error e l'avvio del thread di guardia. La prova
    /// resta breve lo stesso: non attende che la scadenza passi, ma che il
    /// thread di guardia termini, perché una guardia conclusa non può più
    /// intervenire a qualunque distanza da essa.
    #[test]
    fn a_shutdown_completed_in_time_disarms_the_guard() {
        let limit = Duration::from_secs(2);
        let (shutdown, expired) = guarded(limit);
        assert!(shutdown.request(CHANNEL));
        assert!(
            shutdown.complete(),
            "l'arresto è concluso prima della scadenza"
        );
        assert!(shutdown.complete(), "concludere due volte non cambia nulla");
        shutdown.enforce_deadline();
        assert!(!shutdown.expired());

        // Rilasciato il clone della prova, la guardia è l'ultima a tenere lo
        // stato condiviso: quando il suo thread termina, l'azione della
        // scadenza — con il suo canale — è rilasciata e `expired` si scollega.
        // L'attesa serve perché il thread termina dopo la conclusione; se non
        // concludesse mai, la prova lo dice invece di restare bloccata.
        drop(shutdown);
        match expired.recv_timeout(GUARD_PATIENCE) {
            Err(RecvTimeoutError::Disconnected) => {}
            Err(RecvTimeoutError::Timeout) => {
                panic!("la guardia di un arresto concluso non termina entro {GUARD_PATIENCE:?}")
            }
            Ok(declared) => {
                panic!("la guardia di un arresto concluso applica la scadenza: {declared:?}")
            }
        }
    }

    /// La scadenza passata fra un passo e l'altro è applicata da chi esegue
    /// la sequenza — è ciò che resta se il thread di guardia non parte — e
    /// una sola volta: né una seconda chiamata né la guardia la ripetono.
    #[test]
    fn a_deadline_passed_between_two_steps_is_applied_once() {
        let limit = Duration::from_millis(50);
        let (shutdown, expired) = guarded(limit);
        assert!(shutdown.request(CHANNEL));
        std::thread::sleep(limit * 2);
        shutdown.enforce_deadline();
        let declared = expired
            .recv_timeout(Duration::from_secs(5))
            .expect("la scadenza è applicata");
        assert_eq!(declared, limit);
        shutdown.enforce_deadline();
        assert!(
            !shutdown.complete(),
            "oltre la scadenza l'arresto non si conclude"
        );
        // Anche la guardia, allo scadere, non la dichiara una seconda volta.
        assert!(matches!(
            expired.recv_timeout(Duration::from_millis(200)),
            Err(RecvTimeoutError::Timeout)
        ));
    }

    /// La guardia di produzione fa uscire davvero il processo: un passo che
    /// non conclude mai — un `join` o un `wait` bloccato — non lo tiene vivo
    /// oltre la scadenza, la riga è scritta e l'uscita è 1. L'azione di
    /// produzione esce dal processo, quindi la prova si esegue da sola in un
    /// figlio — l'eseguibile delle prove, alla sola prova omonima — con una
    /// scadenza breve: la variabile d'ambiente la legge soltanto la prova nel
    /// figlio, non il binario, che conosce solo [`DEADLINE`].
    #[test]
    fn the_guard_ends_the_process_with_one_at_the_deadline() {
        if std::env::var_os(CHILD).is_some() {
            let shutdown = Shutdown::with_guard(CHILD_LIMIT, |limit| exit_expired(limit));
            shutdown.request(CHANNEL);
            loop {
                std::thread::park();
            }
        }

        let began = Instant::now();
        let mut child = Command::new(std::env::current_exe().expect("eseguibile delle prove"))
            .args(["--exact", CHILD_TEST, "--nocapture"])
            .env(CHILD, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("figlio avviato");
        let mut stderr = child.stderr.take().expect("standard error del figlio");
        let (sent, seen) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            let _ = sent.send(text);
        });
        let status = loop {
            if let Some(status) = child.try_wait().expect("stato del figlio") {
                break status;
            }
            if began.elapsed() >= Duration::from_secs(30) {
                let _ = child.kill();
                let _ = child.wait();
                let text = seen
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap_or_default();
                panic!(
                    "la guardia non ha fatto uscire il figlio entro 30 secondi; standard error:\n{text}"
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let stderr = seen
            .recv_timeout(Duration::from_secs(5))
            .expect("standard error del figlio letto");
        reader.join().expect("lettore concluso");

        assert_eq!(status.code(), Some(1), "{stderr}");
        assert!(
            stderr.contains(REQUESTED),
            "la richiesta è registrata prima della scadenza:\n{stderr}"
        );
        assert!(
            stderr.contains(&expired_line(CHILD_LIMIT)),
            "la riga della scadenza:\n{stderr}"
        );
        assert!(
            !stderr.contains("arresto ordinato completato"),
            "un arresto scaduto non risulta concluso:\n{stderr}"
        );
        assert!(
            began.elapsed() >= CHILD_LIMIT,
            "il figlio non esce prima della scadenza: {:?}",
            began.elapsed()
        );
    }
}
