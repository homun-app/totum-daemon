//! Canale degli eventi dell'adapter: più fonti convergono in un solo
//! ricevitore, così il ciclo principale non fa mai polling sugli hook.
//!
//! - il thread di stdin decodifica i messaggi dell'hub (superficie C);
//! - il thread del socket degli hook consegna le cornici già validate;
//! - il thread di ogni connessione di `PermissionRequest` consegna l'esito
//!   della consegna di una decisione (M5);
//! - il thread di ogni connessione di canale consegna hello, esiti e
//!   chiusure (M6.1);
//! - il thread della versione consegna l'esito di `claude --version`.
//!
//! Mentre l'adapter attende un figlio o la versione, hook e connessioni si
//! servono subito e i messaggi dell'hub si rinviano (`inbox`), in ordine;
//! `shutdown` e i guasti dell'hub interrompono l'attesa e tornano in testa
//! alla coda, dove il ciclo principale li trova per primi.
//!
//! Le scadenze delle richieste — di approvazione, di input e delle richieste
//! trattenute fino al collegamento — non si fermano durante un'attesa: ogni
//! attesa sul canale si limita alla scadenza più urgente e, al risveglio senza
//! eventi, le richieste scadute si chiudono.

use std::io::StdinLock;
use std::sync::mpsc::{RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use totum_contract::ids::RequestId;
use totum_contract::message::{AdapterMessage, Body};

use super::{Adapter, Exit};
use crate::channel_socket::ChannelEvent;
use crate::child::{self, ChildResult, ChildSpec, Control};
use crate::discovery;
use crate::frames::{self, HubFrame};
use crate::hook_socket::ConnectionEvent;
use crate::ids;
use crate::resume;
use crate::signal::HookFrame;

/// Un evento da servire, nell'ordine in cui è arrivato.
pub(super) enum Event {
    /// Messaggio dell'hub, o guasto del canale.
    Hub(Result<AdapterMessage, HubFault>),
    /// Cornice dal socket degli hook, già validata.
    Hook(HookFrame),
    /// Esito di una connessione di `PermissionRequest` tenuta aperta.
    Connection(ConnectionEvent),
    /// Evento del canale di Claude Code (M6.1).
    Channel(ChannelEvent),
    /// Esito del sender del resume di una sessione background (M6.2).
    Resume(ResumeEvent),
    /// Versione del runtime letta all'avvio.
    Version(String),
}

/// L'esito del sender che ha portato una `reply` a una sessione background
/// (M6.2), per la richiesta che l'ha avviato.
pub(super) struct ResumeEvent {
    pub(super) request_id: RequestId,
    pub(super) report: resume::Report,
}

/// Guasto del canale dell'hub: il dettaglio resta fuori da stderr.
#[derive(Debug)]
pub(super) enum HubFault {
    /// Fine di stdin allineata a una cornice: arresto pulito.
    EndOfStream,
    /// Cornice non valida (vuota, troncata, oltre il limite).
    Frame,
    /// Documento non decodificabile come messaggio della superficie C.
    Decode,
    /// Messaggio di un'altra superficie sul canale dell'hub.
    ForeignSurface,
}

impl HubFault {
    /// Esito del processo per questo guasto: la fine di stdin è un arresto
    /// pulito, il resto è un guasto dell'hub che l'adapter non maschera.
    pub(super) fn exit(self) -> Result<(), Exit> {
        match self {
            Self::EndOfStream => Ok(()),
            Self::Frame => Err(Exit::fatal(
                "cornice non valida sul canale dell'hub: il processo termina",
            )),
            Self::Decode => Err(Exit::fatal(
                "messaggio dell'hub non decodificabile sulla superficie C: il processo termina",
            )),
            Self::ForeignSurface => Err(Exit::fatal(
                "messaggio di un'altra superficie sul canale dell'hub: il processo termina",
            )),
        }
    }
}

/// Legge i messaggi dell'hub da stdin fino alla fine o al primo guasto.
pub(super) fn read_hub(mut stdin: StdinLock<'static>, sender: Sender<Event>) {
    loop {
        let item = match frames::read_hub_frame(&mut stdin) {
            Ok(HubFrame::Document(document)) => decode(&document),
            Ok(HubFrame::EndOfStream) => {
                let _ = sender.send(Event::Hub(Err(HubFault::EndOfStream)));
                return;
            }
            Err(_) => {
                let _ = sender.send(Event::Hub(Err(HubFault::Frame)));
                return;
            }
        };
        let stop = item.is_err();
        if sender.send(Event::Hub(item)).is_err() || stop {
            return;
        }
    }
}

fn decode(document: &[u8]) -> Result<AdapterMessage, HubFault> {
    match totum_contract::decode(document) {
        Ok(message) => match message.body {
            Body::Adapter(body) => Ok(body),
            Body::Admin(_) | Body::Controller(_) => Err(HubFault::ForeignSurface),
        },
        Err(_) => Err(HubFault::Decode),
    }
}

/// Legge `<claude> --version` con scadenza e consegna l'esito una volta sola.
pub(super) fn probe_version(spec: ChildSpec, sender: Sender<Event>) {
    let result = child::run(
        &spec,
        &discovery::version_args(),
        discovery::CHILD_BUDGET,
        discovery::VERSION_STDOUT_LIMIT,
        || Ok::<Control, ()>(Control::Continue),
    );
    let version = match result {
        Ok(ChildResult::Stdout(stdout)) => discovery::runtime_version(&stdout),
        _ => ids::UNKNOWN_VERSION.to_owned(),
    };
    let _ = sender.send(Event::Version(version));
}

/// Il canale non ha più mittitori.
pub(super) struct Closed;

impl Adapter {
    /// Prossimo evento dal canale, senza toccare la coda dei rinviati.
    ///
    /// Un'attesa con limite non supera mai la scadenza della richiesta aperta
    /// più urgente, qualunque sia il limite chiesto da chi attende.
    pub(super) fn next_channel_event(
        &mut self,
        timeout: Option<Duration>,
    ) -> Result<Option<Event>, Closed> {
        let deadline = match (
            self.requests.time_to_next_deadline(),
            self.inputs.time_to_next_deadline(),
            self.held.time_to_next_deadline(),
        ) {
            (None, None, None) => None,
            (approvals, inputs, held) => Some(
                approvals
                    .unwrap_or(Duration::MAX)
                    .min(inputs.unwrap_or(Duration::MAX))
                    .min(held.unwrap_or(Duration::MAX)),
            ),
        };
        let timeout = match (timeout, deadline) {
            (None, None) => None,
            (limit, deadline) => Some(
                limit
                    .unwrap_or(Duration::MAX)
                    .min(deadline.unwrap_or(Duration::MAX)),
            ),
        };
        match timeout {
            None => self.events.recv().map(Some).map_err(|_| Closed),
            Some(timeout) => {
                self.events
                    .recv_timeout(timeout)
                    .map(Some)
                    .or_else(|error| match error {
                        RecvTimeoutError::Timeout => Ok(None),
                        RecvTimeoutError::Disconnected => Err(Closed),
                    })
            }
        }
    }

    /// Prossimo evento da servire: prima i rinviati, poi il canale. Hook e
    /// connessioni si servono qui e non tornano al chiamante.
    pub(super) fn pump(&mut self, timeout: Option<Duration>) -> Result<Option<Event>, Exit> {
        loop {
            let event = match self.inbox.pop_front() {
                Some(event) => Some(event),
                // Un canale senza mittitori non torna più: da qui in poi non
                // arrivano altri eventi.
                None => match self.next_channel_event(timeout) {
                    Ok(event) => event,
                    Err(Closed) => {
                        self.closed = true;
                        None
                    }
                },
            };
            // Al risveglio senza eventi si chiudono le richieste la cui
            // decisione è scaduta. Può accadere anche con `timeout` `None`:
            // una richiesta aperta in questo stesso ciclo porta la propria
            // scadenza nell'attesa.
            if event.is_none() {
                self.expire_due()?;
            }
            match event {
                Some(Event::Hook(frame)) => self.hook(frame)?,
                Some(Event::Connection(event)) => self.connection(event)?,
                Some(Event::Channel(event)) => self.channel(event)?,
                Some(Event::Resume(event)) => self.resume_outcome(event)?,
                other => return Ok(other),
            }
        }
    }

    /// Un controllo di chi attende un figlio: serve tutto ciò che è già
    /// arrivato. `Stop` quando l'hub ha chiesto l'arresto o il suo canale è
    /// guasto (l'evento è in testa alla coda dei rinviati).
    pub(super) fn child_tick(&mut self) -> Result<Control, Exit> {
        let mut control = Control::Continue;
        while control == Control::Continue
            && let Ok(Some(event)) = self.next_channel_event(Some(Duration::ZERO))
        {
            control = self.defer_or_serve(event)?;
        }
        // La scadenza delle decisioni corre anche mentre un figlio è in
        // esecuzione.
        self.expire_due()?;
        Ok(control)
    }

    /// Versione del runtime, attendendo la sonda entro la sua scadenza.
    /// `None` se l'attesa va interrotta (evento dell'hub in testa alla coda).
    pub(super) fn runtime_version(&mut self) -> Result<Option<String>, Exit> {
        loop {
            if let Some(version) = &self.runtime_version {
                return Ok(Some(version.clone()));
            }
            let now = Instant::now();
            if now >= self.version_deadline {
                // Non leggibile entro la scadenza: vale `unknown`.
                self.runtime_version = Some(ids::UNKNOWN_VERSION.to_owned());
                return Ok(self.runtime_version.clone());
            }
            let event = match self.next_channel_event(Some(self.version_deadline - now)) {
                Ok(Some(event)) => event,
                // Attesa scaduta senza eventi: al prossimo giro decide la
                // scadenza della versione oppure quella di una richiesta.
                Ok(None) => {
                    self.expire_due()?;
                    continue;
                }
                // Nessuna sonda può più consegnare: la versione resta ignota.
                Err(Closed) => {
                    self.runtime_version = Some(ids::UNKNOWN_VERSION.to_owned());
                    return Ok(self.runtime_version.clone());
                }
            };
            if self.defer_or_serve(event)? == Control::Stop {
                return Ok(None);
            }
        }
    }

    /// Un evento arrivato durante un'attesa: hook e connessioni si servono
    /// subito, la versione si conserva, i messaggi dell'hub si rinviano.
    fn defer_or_serve(&mut self, event: Event) -> Result<Control, Exit> {
        match event {
            Event::Hook(frame) => {
                self.hook(frame)?;
                Ok(Control::Continue)
            }
            Event::Connection(event) => {
                self.connection(event)?;
                Ok(Control::Continue)
            }
            Event::Channel(event) => {
                self.channel(event)?;
                Ok(Control::Continue)
            }
            Event::Resume(event) => {
                self.resume_outcome(event)?;
                Ok(Control::Continue)
            }
            Event::Version(version) => {
                self.runtime_version = Some(version);
                Ok(Control::Continue)
            }
            stop @ (Event::Hub(Ok(AdapterMessage::Shutdown(_))) | Event::Hub(Err(_))) => {
                self.inbox.push_front(stop);
                Ok(Control::Stop)
            }
            deferred @ Event::Hub(Ok(_)) => {
                self.inbox.push_back(deferred);
                Ok(Control::Continue)
            }
        }
    }
}
