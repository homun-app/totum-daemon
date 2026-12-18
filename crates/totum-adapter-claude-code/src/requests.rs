//! Le richieste di approvazione aperte: identificatori, scadenze, decisioni
//! e chiusure.
//!
//! Una richiesta passa per questi stati e non torna mai indietro:
//!
//! ```text
//!   trattenuta ──requestRaised──▶ aperta ──decisione──▶ decisa ──consegna──▶ chiusa
//!                                   │                                     └─ allow scritto ──▶ in attesa ──effetto──▶ chiusa `applied`
//!                                   └─ hook, segnale o scadenza ──▶ chiusa, con `requestResolved` se l'hub la conosceva
//! ```
//!
//! Da C2 la conferma della consegna non chiude un'approvazione: la richiesta
//! resta **in attesa** dell'effetto, e soltanto un `PostToolUse` (o
//! `PostToolUseFailure`) con la stessa impronta dell'azione la chiude con
//! `applied`. Un rifiuto, una consegna mancata e i `detach` la chiudono come
//! prima, senza correzione.
//!
//! - **trattenuta**: appena aperta, se l'ultimo risultato di discovery non ha
//!   ancora riportato all'hub le capability delle approvazioni (specifica,
//!   «Richiesta trattenuta»); l'hub non la conosce, quindi una decisione non
//!   può arrivarle e se si chiude non c'è alcun `requestResolved` da emettere;
//!   il suo `requestRaised` parte con [`Requests::release`], subito dopo il
//!   risultato che riporta le capability — che da M5.1 non dipende più dal
//!   solo intervallo dell'hub, perché il segnale che apre la richiesta porta
//!   all'hub anche un `discoveryHint` (`sessions`);
//! - **aperta**: l'hub la conosce e attende una decisione; tiene aperta la
//!   connessione dell'hook; si chiude localmente, con `requestResolved`, se
//!   l'hook chiude, se arriva un segnale successivo della stessa esecuzione o
//!   se scade la decisione; al `detach` della sessione si chiude in silenzio
//!   ([`Requests::detach_session`]), perché l'hub l'ha già tolta dai
//!   collegati e un avviso sarebbe di provenienza non verificata;
//! - **decisa**: l'hub ha deciso e la decisione è in consegna all'hook; non
//!   produce più `requestResolved` e rifiuta ogni altra decisione; si chiude
//!   con l'esito della consegna (`operationResult`), che arriva in ogni caso:
//!   anche se l'hook se n'è andato con la decisione ancora in coda;
//! - **in attesa** (C2): dopo un `allow` la cui consegna è stata scritta,
//!   l'esito della consegna è `outcomeUnknown` con motivo
//!   `runtimeUnobservable` e la richiesta resta in attesa dell'effetto. La
//!   chiude soltanto un `PostToolUse`/`PostToolUseFailure` della stessa
//!   esecuzione con la stessa impronta dell'azione ([`Requests::note_effect`]),
//!   con `requestResolved` `applied`; un `detach` o l'abbandono della sessione
//!   la chiudono in silenzio e in modo definitivo. Un rifiuto non attende:
//!   nel runtime reale non c'è un effetto che lo dimostri ([da validare]);
//! - **chiusa**: resta ricordata soltanto per rifiutare le decisioni che
//!   arrivano tardi, con il codice che dipende dal motivo (`alreadyResolved`
//!   oppure `requestExpired`). Una richiesta in attesa, per le decisioni, è
//!   già chiusa.
//!
//! Più richieste che si chiudono insieme, o che partono insieme dopo una
//! discovery, seguono l'ordine di apertura: mai quello della mappa interna.
//!
//! Rilasciando la connessione di una richiesta aperta la si chiude senza
//! decisione: è l'unico modo in cui una richiesta smette di attendere, così
//! nessuna connessione può restare aperta per dimenticanza. Le funzioni sono
//! pure rispetto all'I/O della superficie C: restituiscono ciò che l'adapter
//! deve emettere.

use std::collections::{HashMap, VecDeque};
use std::process;
use std::time::{Duration, Instant};

use totum_contract::error::ErrorCode;
use totum_contract::ids::{InvalidValue, OperationId, RequestId, SessionId};
use totum_contract::surface_b::ActionDigest;
use totum_contract::surface_c::{
    OperationOutcome, RequestRaised, RequestResolution, UnknownOutcomeReason,
};

use crate::hook_socket::{Connection, ConnectionEvent, ConnectionOutcome};

/// Chiusure ricordate, dalle più recenti: servono a rifiutare una decisione
/// che arriva tardi, e non possono crescere con la vita del processo.
const REMEMBERED_CLOSURES: usize = 256;

/// Prefisso dell'identificatore di una richiesta.
const REQUEST_PREFIX: &str = "cc-r";

/// Stato di una richiesta come la vede chi deve decidere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum View {
    /// Aperta e nota all'hub: attende una decisione.
    Open,
    /// Aperta ma trattenuta: l'hub non la conosce ancora, e una decisione
    /// non può arrivarle.
    Held,
    /// Decisa dall'hub: la decisione è in consegna all'hook.
    Decided,
    /// Chiusa senza un esito consegnato all'hub, per il motivo indicato.
    Closed(ClosedReason),
}

/// Perché una richiesta si è chiusa senza un esito consegnato all'hub.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClosedReason {
    /// Chiusa dall'adapter (hook, segnale, `detach`), oppure dopo la consegna
    /// di una decisione dell'hub: una decisione successiva arriva troppo tardi.
    Resolved,
    /// Chiusa perché la decisione è scaduta.
    Expired,
}

impl ClosedReason {
    /// Codice del rifiuto di una decisione per una richiesta chiusa.
    pub(crate) fn rejection(self) -> ErrorCode {
        match self {
            Self::Resolved => ErrorCode::AlreadyResolved,
            Self::Expired => ErrorCode::RequestExpired,
        }
    }

    /// Dettaglio redatto dello stesso rifiuto.
    pub(crate) fn detail(self) -> &'static str {
        match self {
            Self::Resolved => {
                "the request was already decided, or closed by the runtime before the decision"
            }
            Self::Expired => "the decision deadline of the request has passed",
        }
    }
}

/// Una richiesta che l'adapter chiude da sé, senza una decisione dell'hub.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LocalClose {
    pub(crate) session_id: SessionId,
    pub(crate) request_id: RequestId,
    pub(crate) resolution: RequestResolution,
}

/// Ciò che l'adapter deve emettere dopo l'esito della connessione di una
/// richiesta ([`Requests::on_connection`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Emission {
    /// `requestResolved`: l'hook è andato via da una richiesta aperta.
    Resolved(LocalClose),
    /// `operationResult`: la consegna di una decisione è finita.
    Result(OperationId, OperationOutcome),
}

#[derive(Debug)]
enum Status {
    /// Aperta, trattenuta o già segnalata: tiene aperta la connessione
    /// dell'hook fino alla scadenza o a una decisione dell'hub.
    Open {
        deadline: Instant,
        connection: Connection,
        /// Il `requestRaised` di una richiesta **trattenuta**, che l'hub non
        /// conosce ancora; `None` quando la richiesta è già stata segnalata.
        held: Option<RequestRaised>,
    },
    /// Decisa dall'hub: la decisione è in consegna all'hook.
    Decided {
        operation_id: OperationId,
        /// La decisione è un'approvazione: la consegna scritta lascia la
        /// richiesta in attesa dell'effetto (C2).
        allow: bool,
    },
    /// Decisa e consegnata (C2): chiusa per le decisioni, attende l'effetto
    /// con l'impronta indicata; `None` quando l'attesa è finita o è stata
    /// abbandonata.
    Settled {
        awaits: Option<ActionDigest>,
    },
    Closed(ClosedReason),
}

#[derive(Debug)]
struct Record {
    session_id: SessionId,
    /// Numero d'ordine dell'apertura: le chiusure e i `requestRaised` di più
    /// richieste seguono questo, mai l'ordine della mappa.
    sequence: u64,
    /// Impronta dell'azione proposta: è quella che un effetto deve ripetere
    /// per provare l'esecuzione (C2).
    action: ActionDigest,
    status: Status,
}

/// Le richieste di approvazione della vita del processo dell'adapter.
#[derive(Debug)]
pub(crate) struct Requests {
    timeout: Duration,
    next: u64,
    records: HashMap<RequestId, Record>,
    /// Chiusure, dalla più vecchia: le prime a essere dimenticate.
    remembered: VecDeque<RequestId>,
}

impl Requests {
    pub(crate) fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            next: 0,
            records: HashMap::new(),
            remembered: VecDeque::new(),
        }
    }

    /// La scadenza della decisione di ogni richiesta.
    pub(crate) fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Apre una richiesta per `session_id`, aperta all'istante `opened`, con
    /// un identificatore nuovo per la vita del processo e l'impronta
    /// dell'azione proposta, che un effetto deve ripetere (C2). `connect`
    /// stabilisce la connessione dell'hook e riceve l'identificatore; se non
    /// ci riesce la richiesta non si apre e l'esito è `None`.
    ///
    /// Chi apre una richiesta la segnala subito all'hub con `requestRaised`,
    /// oppure, se l'hub non può ancora accettarla, la trattiene con
    /// [`Self::hold`].
    pub(crate) fn open(
        &mut self,
        session_id: SessionId,
        opened: Instant,
        action: ActionDigest,
        connect: impl FnOnce(RequestId) -> Option<Connection>,
    ) -> Result<Option<RequestId>, InvalidValue> {
        self.next += 1;
        let request_id =
            RequestId::new(format!("{REQUEST_PREFIX}-{}-{}", process::id(), self.next))?;
        let Some(connection) = connect(request_id.clone()) else {
            return Ok(None);
        };
        let Some(deadline) = opened.checked_add(self.timeout) else {
            // Una scadenza fuori dal tempo rappresentabile non è una scadenza:
            // `connection` si chiude appena rilasciata.
            return Ok(None);
        };
        self.records.insert(
            request_id.clone(),
            Record {
                session_id,
                sequence: self.next,
                action,
                status: Status::Open {
                    deadline,
                    connection,
                    held: None,
                },
            },
        );
        Ok(Some(request_id))
    }

    /// Trattiene una richiesta appena aperta (specifica, «Richiesta
    /// trattenuta»): l'hub non la conosce finché una discovery non gli riporta
    /// le capability delle approvazioni, quindi `raised` resta qui e parte
    /// con [`Self::release`]. Se nel frattempo la richiesta si chiude, non c'è
    /// alcun `requestResolved` da emettere: l'hub non l'ha mai conosciuta.
    pub(crate) fn hold(&mut self, raised: RequestRaised) {
        if let Some(record) = self.records.get_mut(&raised.request_id)
            && let Status::Open { held, .. } = &mut record.status
        {
            *held = Some(raised);
        }
    }

    /// Le richieste trattenute di `session_id`, nell'ordine di apertura: la
    /// discovery ha appena riportato all'hub le capability delle approvazioni
    /// e i loro `requestRaised` partono subito dopo il risultato. Da quel
    /// momento l'hub le conosce.
    pub(crate) fn release(&mut self, session_id: &SessionId) -> Vec<RequestRaised> {
        let held: Vec<RequestId> = self
            .open_in_order()
            .into_iter()
            .filter(|(_, record)| {
                record.session_id == *session_id
                    && matches!(record.status, Status::Open { held: Some(_), .. })
            })
            .map(|(request, _)| request.clone())
            .collect();
        held.into_iter()
            .filter_map(
                |request| match &mut self.records.get_mut(&request)?.status {
                    Status::Open { held, .. } => held.take(),
                    _ => None,
                },
            )
            .collect()
    }

    /// Stato di una richiesta e sessione a cui appartiene; `None` se
    /// l'adapter non la conosce.
    pub(crate) fn find(&self, request: &RequestId) -> Option<(SessionId, View)> {
        let record = self.records.get(request)?;
        let view = match &record.status {
            Status::Open { held: None, .. } => View::Open,
            Status::Open { held: Some(_), .. } => View::Held,
            Status::Decided { .. } => View::Decided,
            Status::Settled { .. } => View::Closed(ClosedReason::Resolved),
            Status::Closed(reason) => View::Closed(*reason),
        };
        Some((record.session_id.clone(), view))
    }

    /// Tempo che manca alla scadenza della richiesta aperta più urgente
    /// (trattenuta o segnalata); `None` senza richieste aperte.
    pub(crate) fn time_to_next_deadline(&self) -> Option<Duration> {
        self.records
            .values()
            .filter_map(|record| match &record.status {
                Status::Open { deadline, .. } => {
                    Some(deadline.saturating_duration_since(Instant::now()))
                }
                _ => None,
            })
            .min()
    }

    /// Chiude le richieste la cui decisione è scaduta a `now`, nell'ordine di
    /// apertura. Una richiesta trattenuta si chiude senza `requestResolved`.
    pub(crate) fn expire(&mut self, now: Instant) -> Vec<LocalClose> {
        let due: Vec<RequestId> = self
            .open_in_order()
            .into_iter()
            .filter_map(|(request, record)| match &record.status {
                Status::Open { deadline, .. } if *deadline <= now => Some(request.clone()),
                _ => None,
            })
            .collect();
        due.into_iter()
            .filter_map(|request| {
                self.resolve(
                    &request,
                    RequestResolution::OutcomeUnknown,
                    ClosedReason::Expired,
                )
            })
            .collect()
    }

    /// Chiude tutte le richieste ancora aperte di una sessione (un segnale
    /// successivo dell'esecuzione), nell'ordine di apertura. Le trattenute
    /// si chiudono senza `requestResolved`.
    pub(crate) fn resolve_session(
        &mut self,
        session_id: &SessionId,
        resolution: RequestResolution,
    ) -> Vec<LocalClose> {
        self.open_of(session_id)
            .into_iter()
            .filter_map(|request| self.resolve(&request, resolution, ClosedReason::Resolved))
            .collect()
    }

    /// Chiude in silenzio le richieste ancora aperte di una sessione al suo
    /// `detach`, trattenute comprese: le connessioni si chiudono senza
    /// decisione e non c'è alcun `requestResolved` da emettere. L'hub toglie
    /// la sessione dai collegati prima di inviare `detach` e un avviso per
    /// quella sessione arriverebbe come di provenienza non verificata. Le
    /// richieste restano ricordate come chiuse, così una decisione successiva
    /// riceve `alreadyResolved`. Le attese di un effetto (C2) si abbandonano
    /// senza correzione: la sessione non è più collegata.
    pub(crate) fn detach_session(&mut self, session_id: &SessionId) {
        for request in self.open_of(session_id) {
            self.close(&request, ClosedReason::Resolved);
        }
        for record in self.records.values_mut() {
            if record.session_id == *session_id
                && let Status::Settled { awaits } = &mut record.status
            {
                *awaits = None;
            }
        }
    }

    /// Abbandona le richieste ancora aperte — trattenute comprese — di una
    /// sessione che la discovery non dichiara più: le connessioni si chiudono
    /// senza decisione e senza un `requestResolved` da emettere. Per l'hub
    /// quella sessione non è più collegata, e una sua richiesta scade da sé
    /// alla scadenza dichiarata. Le richieste già decise completano la
    /// consegna; le attese di un effetto si abbandonano con la sessione.
    pub(crate) fn drop_session(&mut self, session_id: &SessionId) {
        self.records.retain(|_, record| {
            !(record.session_id == *session_id
                && matches!(record.status, Status::Open { .. } | Status::Settled { .. }))
        });
    }

    /// L'hub ha deciso: la richiesta lascia lo stato aperto e la sua
    /// connessione passa a chi deve consegnare la decisione. `allow` è vero
    /// per un'approvazione, che dopo la consegna resta in attesa
    /// dell'effetto (C2). `None` se non era aperta e già segnalata: una
    /// richiesta trattenuta non si può decidere, perché l'hub non la conosce.
    pub(crate) fn accept(
        &mut self,
        request: &RequestId,
        operation_id: OperationId,
        allow: bool,
    ) -> Option<Connection> {
        let record = self.records.get_mut(request)?;
        match std::mem::replace(&mut record.status, Status::Closed(ClosedReason::Resolved)) {
            Status::Open {
                held: None,
                connection,
                ..
            } => {
                record.status = Status::Decided {
                    operation_id,
                    allow,
                };
                Some(connection)
            }
            other => {
                record.status = other;
                None
            }
        }
    }

    /// La consegna della decisione è finita: la richiesta si chiude e
    /// l'operazione dell'hub riceve l'esito. `delivered` è vero quando la
    /// decisione è stata scritta (confermata o no). Per un `allow` scritto la
    /// richiesta non si chiude del tutto: resta in attesa dell'effetto (C2),
    /// chiusa per le decisioni e senza scadenza. `None` se non era decisa.
    pub(crate) fn settle(
        &mut self,
        request: &RequestId,
        delivered: bool,
    ) -> Option<(OperationId, SessionId)> {
        let record = self.records.get_mut(request)?;
        let Status::Decided {
            operation_id,
            allow,
        } = &record.status
        else {
            return None;
        };
        let operation_id = operation_id.clone();
        let session_id = record.session_id.clone();
        record.status = if *allow && delivered {
            Status::Settled {
                awaits: Some(record.action.clone()),
            }
        } else {
            Status::Closed(ClosedReason::Resolved)
        };
        self.remember(request.clone());
        Some((operation_id, session_id))
    }

    /// Un `PostToolUse`/`PostToolUseFailure` con l'impronta `digest` prova
    /// che un'azione approvata è stata eseguita (C2): chiude, con
    /// `requestResolved` `applied`, la più vecchia richiesta in attesa della
    /// stessa sessione con quella impronta. Un evento chiude al più una
    /// richiesta; senza corrispondenza non produce nulla.
    pub(crate) fn note_effect(
        &mut self,
        session_id: &SessionId,
        digest: &ActionDigest,
    ) -> Option<LocalClose> {
        let request = self
            .records
            .iter()
            .filter(|(_, record)| {
                record.session_id == *session_id
                    && matches!(&record.status, Status::Settled { awaits: Some(action) } if action == digest)
            })
            .min_by_key(|(_, record)| record.sequence)
            .map(|(request, _)| request.clone())?;
        let record = self.records.get_mut(&request)?;
        if let Status::Settled { awaits } = &mut record.status {
            *awaits = None;
        }
        Some(LocalClose {
            session_id: session_id.clone(),
            request_id: request,
            resolution: RequestResolution::Applied,
        })
    }

    /// Applica l'esito riferito dal thread della connessione di una richiesta
    /// e restituisce ciò che l'adapter deve emettere: al più una volta per
    /// richiesta.
    ///
    /// Una richiesta aperta da cui l'hook è andato via si chiude localmente.
    /// Una richiesta decisa riceve sempre l'esito della sua operazione: dalla
    /// consegna, oppure — se l'hook se n'è andato mentre la decisione era
    /// ancora in coda al thread, e il thread non l'ha scritta — come
    /// `connectionLost`. È la gara fra la decisione dell'hub e la fine
    /// dell'hook: qualunque ordine prendano, nessuna operazione accettata
    /// resta senza esito.
    pub(crate) fn on_connection(&mut self, event: ConnectionEvent) -> Option<Emission> {
        if event.outcome != ConnectionOutcome::Gone {
            let outcome = event.outcome.operation_outcome()?;
            // Scritta e confermata, o scritta senza conferma: la decisione è
            // arrivata all'hook. Non scritta: no.
            let delivered = matches!(
                event.outcome,
                ConnectionOutcome::Confirmed | ConnectionOutcome::Unconfirmed
            );
            let (operation_id, _session_id) = self.settle(&event.request_id, delivered)?;
            return Some(Emission::Result(operation_id, outcome));
        }
        // Prima di una decisione è una chiusura locale, con `requestResolved`
        // (una trattenuta si chiude senza).
        if let Some(close) = self.resolve(
            &event.request_id,
            RequestResolution::Applied,
            ClosedReason::Resolved,
        ) {
            return Some(Emission::Resolved(close));
        }
        // Dopo: l'operazione era accettata e la decisione non è mai stata
        // scritta. L'esito è incerto per connessione persa.
        self.settle(&event.request_id, false)
            .map(|(operation_id, _)| {
                Emission::Result(
                    operation_id,
                    OperationOutcome::OutcomeUnknown {
                        reason: UnknownOutcomeReason::ConnectionLost,
                    },
                )
            })
    }

    /// Le richieste aperte — trattenute o già segnalate — nell'ordine di
    /// apertura. Ciò che l'adapter emette per più richieste alla volta segue
    /// questo ordine, mai quello della mappa.
    fn open_in_order(&self) -> Vec<(&RequestId, &Record)> {
        let mut open: Vec<(&RequestId, &Record)> = self
            .records
            .iter()
            .filter(|(_, record)| matches!(record.status, Status::Open { .. }))
            .collect();
        open.sort_unstable_by_key(|(_, record)| record.sequence);
        open
    }

    /// Le richieste ancora aperte — trattenute o già segnalate — di una
    /// sessione, nell'ordine di apertura.
    fn open_of(&self, session_id: &SessionId) -> Vec<RequestId> {
        self.open_in_order()
            .into_iter()
            .filter(|(_, record)| record.session_id == *session_id)
            .map(|(request, _)| request.clone())
            .collect()
    }

    /// Chiude una richiesta aperta — trattenuta o già segnalata — e
    /// restituisce la sua sessione quando l'hub la conosceva, cioè quando c'è
    /// un `requestResolved` da emettere; `None` se non era aperta oppure era
    /// trattenuta: l'hub non l'ha mai conosciuta e non c'è nulla da emettere.
    /// Sostituendo lo stato si rilascia la connessione, che si chiude senza
    /// decisione. La chiusura resta ricordata.
    fn close(&mut self, request: &RequestId, reason: ClosedReason) -> Option<SessionId> {
        let record = self.records.get_mut(request)?;
        let Status::Open { held, .. } = &record.status else {
            return None;
        };
        let announced = held.is_none();
        let session_id = record.session_id.clone();
        record.status = Status::Closed(reason);
        self.remember(request.clone());
        announced.then_some(session_id)
    }

    /// Chiude una richiesta aperta con la risoluzione indicata e restituisce
    /// il `requestResolved` da emettere; `None` se non era aperta o era
    /// trattenuta ([`Self::close`]).
    fn resolve(
        &mut self,
        request: &RequestId,
        resolution: RequestResolution,
        reason: ClosedReason,
    ) -> Option<LocalClose> {
        let session_id = self.close(request, reason)?;
        Some(LocalClose {
            session_id,
            request_id: request.clone(),
            resolution,
        })
    }

    /// Ricorda una chiusura, dimenticando la più vecchia oltre il limite.
    fn remember(&mut self, request: RequestId) {
        self.remembered.push_back(request);
        while self.remembered.len() > REMEMBERED_CLOSURES {
            let Some(oldest) = self.remembered.pop_front() else {
                break;
            };
            self.records.remove(&oldest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc;

    use totum_contract::surface_b::{ActionDigest, RequestKind, StructuredAction};
    use totum_contract::surface_c::RequestResolution::{Applied, OutcomeUnknown};

    fn session(name: &str) -> SessionId {
        SessionId::new(format!("cc:{name}:1:1")).expect("sessione")
    }

    fn operation(name: &str) -> OperationId {
        OperationId::new(name).expect("operazione")
    }

    /// Una connessione tenuta aperta come quella di una richiesta reale: un
    /// thread sorveglia l'altro estremo finché la connessione è rilasciata.
    fn connection() -> Connection {
        let (stream, _peer) = UnixStream::pair().expect("pair");
        let (reports, _receiver) = mpsc::channel();
        Connection::spawn(
            stream,
            RequestId::new("req-test").expect("id"),
            move |event| {
                let _ = reports.send(event);
            },
        )
        .expect("thread")
    }

    fn table(timeout: Duration) -> Requests {
        Requests::new(timeout)
    }

    /// Impronta di riferimento della specifica.
    const REF: &str = "fef624c22d0aff5a51a7d5e4fa2771016cc2149e8ab40c452409d9ad45f3c1b5";
    /// Un'impronta diversa da quella delle richieste di prova.
    const OTHER: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn digest(text: &str) -> ActionDigest {
        ActionDigest::new(text).expect("impronta")
    }

    /// Apre una richiesta con una connessione reale e l'impronta `REF`.
    fn open(requests: &mut Requests, session_id: &SessionId, opened: Instant) -> RequestId {
        open_with(requests, session_id, opened, REF)
    }

    fn open_with(
        requests: &mut Requests,
        session_id: &SessionId,
        opened: Instant,
        action: &str,
    ) -> RequestId {
        requests
            .open(session_id.clone(), opened, digest(action), |_| {
                Some(connection())
            })
            .expect("identificatore")
            .expect("richiesta aperta")
    }

    /// Il `requestRaised` di una richiesta appena aperta, come lo costruisce
    /// l'adapter: tutto è calcolato all'apertura.
    fn raised(requests: &Requests, request: &RequestId, expires_at_unix_ms: u64) -> RequestRaised {
        let (session_id, _) = requests.find(request).expect("conosciuta");
        RequestRaised {
            session_id,
            session_revision: 1,
            request_id: request.clone(),
            kind: RequestKind::Approval,
            action: StructuredAction {
                description: "Bash: true".to_owned(),
                digest: digest(REF),
            },
            explanation: None,
            expires_at_unix_ms: Some(expires_at_unix_ms),
            reported_risk: None,
        }
    }

    /// L'esito che il thread della connessione riferisce.
    fn reported(request: &RequestId, outcome: ConnectionOutcome) -> ConnectionEvent {
        ConnectionEvent {
            request_id: request.clone(),
            outcome,
        }
    }

    fn gone(request: &RequestId) -> ConnectionEvent {
        reported(request, ConnectionOutcome::Gone)
    }

    fn lost() -> OperationOutcome {
        OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::ConnectionLost,
        }
    }

    fn closes_to(closed: &[LocalClose], requests: &Requests) -> Vec<(RequestId, View)> {
        closed
            .iter()
            .map(|close| {
                let (session_id, view) = requests.find(&close.request_id).expect("ricordata");
                assert_eq!(session_id, close.session_id);
                (close.request_id.clone(), view)
            })
            .collect()
    }

    /// Attende che l'altro estremo legga il fine flusso: la connessione della
    /// richiesta si è chiusa.
    fn assert_closes(mut peer: UnixStream, what: &str) {
        peer.set_nonblocking(true).expect("non bloccante");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match peer.read(&mut [0u8; 1]) {
                Ok(0) => return,
                Ok(_) => panic!("{what}: la connessione ha scritto una decisione"),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    assert!(
                        Instant::now() < deadline,
                        "{what}: connessione ancora aperta"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("{what}: lettura fallita: {error}"),
            }
        }
    }

    #[test]
    fn identifiers_are_new_and_follow_the_contract_rules() {
        let mut requests = table(Duration::from_secs(5));
        let now = Instant::now();
        let session = session("one");
        let ids: Vec<RequestId> = (0..3).map(|_| open(&mut requests, &session, now)).collect();
        assert_ne!(ids[0], ids[1]);
        assert_ne!(ids[1], ids[2]);
        for id in &ids {
            assert_eq!(
                requests.find(id),
                Some((session.clone(), View::Open)),
                "{id}"
            );
            let text = id.as_str();
            assert!(text.starts_with("cc-r-"), "{text}");
            assert!(
                text.bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            );
        }
        // Una richiesta sconosciuta non ha stato.
        assert_eq!(
            requests.find(&RequestId::new("cc-r-none").expect("id")),
            None
        );
    }

    #[test]
    fn a_request_opens_only_with_its_connection() {
        let mut requests = table(Duration::from_secs(5));
        let opened = Instant::now();
        let outcome = requests
            .open(session("one"), opened, digest(REF), |_| None)
            .expect("identificatore");
        assert_eq!(outcome, None);
        // L'identificatore non consumato non compare tra le richieste.
        let id = RequestId::new(format!("cc-r-{}-1", process::id())).expect("id");
        assert_eq!(requests.find(&id), None);
        assert_eq!(requests.time_to_next_deadline(), None);
    }

    #[test]
    fn the_deadline_of_the_most_urgent_request_drives_the_wait() {
        let mut requests = table(Duration::from_secs(2));
        assert_eq!(requests.time_to_next_deadline(), None);
        let session = session("one");
        let first = open(&mut requests, &session, Instant::now());
        let left = requests.time_to_next_deadline().expect("scadenza");
        assert!(
            left <= Duration::from_secs(2) && left > Duration::from_millis(1_500),
            "{left:?}"
        );
        // La più urgente vince, anche se ne arrivano dopo.
        std::thread::sleep(Duration::from_millis(100));
        let second = open(&mut requests, &session, Instant::now());
        assert_ne!(second, first);
        let left = requests.time_to_next_deadline().expect("scadenza");
        assert!(left <= Duration::from_millis(1_900), "{left:?}");
        // Una richiesta decisa non ha più scadenza; resta quella della seconda.
        requests
            .accept(&first, operation("op-1"), false)
            .expect("connessione");
        let left = requests.time_to_next_deadline().expect("scadenza");
        assert!(
            left <= Duration::from_secs(2) && left > Duration::from_millis(1_500),
            "{left:?}"
        );
        requests.resolve_session(&session, OutcomeUnknown);
        assert_eq!(requests.time_to_next_deadline(), None);
    }

    #[test]
    fn expiry_closes_with_an_unknown_outcome_and_rejects_as_expired() {
        let mut requests = table(Duration::from_millis(100));
        let session = session("one");
        let request = open(&mut requests, &session, Instant::now());
        // Prima della scadenza non accade nulla.
        assert!(requests.expire(Instant::now()).is_empty());
        assert_eq!(requests.find(&request), Some((session.clone(), View::Open)));
        std::thread::sleep(Duration::from_millis(150));
        let closed = requests.expire(Instant::now());
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].resolution, OutcomeUnknown);
        assert_eq!(
            closes_to(&closed, &requests),
            vec![(request.clone(), View::Closed(ClosedReason::Expired))]
        );
        assert_eq!(ClosedReason::Expired.rejection(), ErrorCode::RequestExpired);
        // La chiusura è definitiva.
        assert!(requests.expire(Instant::now()).is_empty());
        assert_eq!(requests.on_connection(gone(&request)), None);
        assert!(requests.accept(&request, operation("op"), false).is_none());
        assert_eq!(requests.time_to_next_deadline(), None);
    }

    #[test]
    fn a_hook_that_goes_away_closes_the_request_as_applied() {
        let mut requests = table(Duration::from_secs(5));
        let session = session("one");
        let request = open(&mut requests, &session, Instant::now());
        let closed = requests
            .on_connection(gone(&request))
            .expect("chiusura locale");
        assert_eq!(
            closed,
            Emission::Resolved(LocalClose {
                session_id: session.clone(),
                request_id: request.clone(),
                resolution: Applied
            })
        );
        assert_eq!(
            requests.find(&request),
            Some((session, View::Closed(ClosedReason::Resolved)))
        );
        assert_eq!(
            ClosedReason::Resolved.rejection(),
            ErrorCode::AlreadyResolved
        );
        // Un solo `requestResolved` per richiesta.
        assert_eq!(requests.on_connection(gone(&request)), None);
    }

    #[test]
    fn a_later_signal_closes_only_the_open_requests_of_the_session() {
        let mut requests = table(Duration::from_secs(5));
        let one = session("one");
        let other = session("two");
        let now = Instant::now();
        let a = open(&mut requests, &one, now);
        let b = open(&mut requests, &one, now);
        let c = open(&mut requests, &other, now);
        requests
            .accept(&b, operation("op-b"), false)
            .expect("connessione");

        let closed = requests.resolve_session(&one, Applied);
        assert_eq!(
            closes_to(&closed, &requests),
            vec![(a.clone(), View::Closed(ClosedReason::Resolved))]
        );
        assert_eq!(closed[0].resolution, Applied);
        assert_eq!(requests.find(&b), Some((one.clone(), View::Decided)));
        assert_eq!(requests.find(&c), Some((other.clone(), View::Open)));
        // La stessa chiusura due volte non produce nulla.
        assert!(requests.resolve_session(&one, Applied).is_empty());
        // Un segnale di una sessione senza richieste non produce nulla.
        assert!(
            requests
                .resolve_session(&session("three"), Applied)
                .is_empty()
        );
    }

    #[test]
    fn a_detach_closes_the_requests_of_the_session_without_a_resolution() {
        // L'hub toglie la sessione dai collegati prima di inviare `detach`: un
        // `requestResolved` arriverebbe come di provenienza non verificata.
        // Le richieste si chiudono lo stesso, in silenzio, e una decisione
        // successiva le trova chiuse.
        let mut requests = table(Duration::from_secs(5));
        let one = session("one");
        let other = session("two");
        let now = Instant::now();
        let a = open(&mut requests, &one, now);
        let b = open(&mut requests, &one, now);
        let held = open(&mut requests, &one, now);
        requests.hold(raised(&requests, &held, 1_000));
        let decided = open(&mut requests, &one, now);
        requests
            .accept(&decided, operation("op-decided"), false)
            .expect("connessione");
        let c = open(&mut requests, &other, now);

        requests.detach_session(&one);
        for request in [&a, &b, &held] {
            assert_eq!(
                requests.find(request),
                Some((one.clone(), View::Closed(ClosedReason::Resolved))),
                "{request}"
            );
            assert!(
                requests
                    .accept(request, operation("op-late"), false)
                    .is_none()
            );
        }
        // Più nulla da emettere per queste richieste, da nessuna via.
        assert!(requests.resolve_session(&one, Applied).is_empty());
        assert!(requests.release(&one).is_empty());
        assert_eq!(requests.on_connection(gone(&a)), None);
        assert_eq!(requests.on_connection(gone(&held)), None);
        // La scadenza non le riguarda più: resta quella dell'altra sessione.
        let closed = requests.expire(now + Duration::from_secs(10));
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].request_id, c);
        assert_eq!(requests.time_to_next_deadline(), None);
        // Una seconda chiamata, o il `detach` di una sessione sconosciuta,
        // non hanno più nulla da chiudere.
        requests.detach_session(&one);
        requests.detach_session(&session("three"));
        // La richiesta già decisa completa la consegna.
        assert_eq!(
            requests.settle(&decided, false),
            Some((operation("op-decided"), one.clone()))
        );
        assert_eq!(
            requests.find(&c).map(|(_, view)| view),
            Some(View::Closed(ClosedReason::Expired))
        );
    }

    #[test]
    fn a_detach_closes_the_connections_without_a_decision() {
        // Una richiesta segnalata e una trattenuta: in entrambi i casi l'hook
        // legge il fine flusso, non una decisione.
        let mut requests = table(Duration::from_secs(5));
        let session = session("one");
        let mut peers = Vec::new();
        let mut opened = Vec::new();
        for _ in 0..2 {
            let (stream, peer) = UnixStream::pair().expect("pair");
            let (reports, _receiver) = mpsc::channel();
            let request = requests
                .open(session.clone(), Instant::now(), digest(REF), |request_id| {
                    Connection::spawn(stream, request_id, move |event| {
                        let _ = reports.send(event);
                    })
                    .ok()
                })
                .expect("identificatore")
                .expect("richiesta aperta");
            peers.push(peer);
            opened.push(request);
        }
        requests.hold(raised(&requests, &opened[1], 1_000));
        requests.detach_session(&session);
        for (peer, request) in peers.into_iter().zip(opened) {
            assert_closes(peer, "richiesta chiusa dal `detach`");
            assert_eq!(
                requests.find(&request),
                Some((session.clone(), View::Closed(ClosedReason::Resolved)))
            );
        }
    }

    #[test]
    fn a_decided_request_awaits_its_outcome_and_refuses_other_decisions() {
        let mut requests = table(Duration::from_millis(100));
        let session = session("one");
        let request = open(&mut requests, &session, Instant::now());
        requests
            .accept(&request, operation("op-1"), false)
            .expect("connessione");
        assert_eq!(
            requests.find(&request),
            Some((session.clone(), View::Decided))
        );
        // Nessun'altra decisione, nessuna chiusura locale, nessuna scadenza.
        // (Un hook che se ne va ora non è una chiusura locale: è l'esito
        // dell'operazione, e lo prova
        // `the_race_between_a_decision_and_the_end_of_the_hook_leaves_no_operation_without_an_outcome`.)
        assert!(
            requests
                .accept(&request, operation("op-2"), false)
                .is_none()
        );
        assert!(requests.resolve_session(&session, Applied).is_empty());
        std::thread::sleep(Duration::from_millis(150));
        assert!(requests.expire(Instant::now()).is_empty());
        assert_eq!(
            requests.find(&request),
            Some((session.clone(), View::Decided))
        );
        // L'esito della consegna chiude la richiesta e nomina l'operazione.
        assert_eq!(
            requests.settle(&request, false),
            Some((operation("op-1"), session.clone()))
        );
        assert_eq!(
            requests.find(&request),
            Some((session, View::Closed(ClosedReason::Resolved)))
        );
        assert!(requests.settle(&request, false).is_none());
        assert!(
            requests
                .accept(&request, operation("op-3"), false)
                .is_none()
        );
    }

    #[test]
    fn the_outcome_of_a_delivery_reaches_the_operation_once() {
        for (outcome, expected) in [
            (
                ConnectionOutcome::Confirmed,
                OperationOutcome::OutcomeUnknown {
                    reason: UnknownOutcomeReason::RuntimeUnobservable,
                },
            ),
            (
                ConnectionOutcome::Unconfirmed,
                OperationOutcome::OutcomeUnknown {
                    reason: UnknownOutcomeReason::NoAcknowledgement,
                },
            ),
            (ConnectionOutcome::Unwritten, lost()),
        ] {
            let mut requests = table(Duration::from_secs(5));
            let session = session("one");
            let request = open(&mut requests, &session, Instant::now());
            // Prima di una decisione l'esito di una consegna non riguarda
            // nessuna operazione.
            assert_eq!(requests.on_connection(reported(&request, outcome)), None);
            assert_eq!(requests.find(&request), Some((session.clone(), View::Open)));
            requests
                .accept(&request, operation("op-1"), false)
                .expect("connessione");
            assert_eq!(
                requests.on_connection(reported(&request, outcome)),
                Some(Emission::Result(operation("op-1"), expected.clone())),
                "{outcome:?}"
            );
            assert_eq!(
                requests.find(&request),
                Some((session, View::Closed(ClosedReason::Resolved)))
            );
            // Una volta sola.
            assert_eq!(requests.on_connection(reported(&request, outcome)), None);
        }
    }

    #[test]
    fn the_race_between_a_decision_and_the_end_of_the_hook_leaves_no_operation_without_an_outcome()
    {
        // L'hook se n'è andato per primo: chiusura locale, e la decisione
        // dell'hub arriva tardi.
        let mut requests = table(Duration::from_secs(5));
        let session = session("one");
        let request = open(&mut requests, &session, Instant::now());
        assert!(matches!(
            requests.on_connection(gone(&request)),
            Some(Emission::Resolved(_))
        ));
        assert!(
            requests
                .accept(&request, operation("op-late"), false)
                .is_none()
        );

        // L'hub ha deciso per primo e la connessione non c'è più: la decisione
        // non parte e l'operazione si salda subito (`Adapter::decide`).
        let request = open(&mut requests, &session, Instant::now());
        requests
            .accept(&request, operation("op-lost"), false)
            .expect("connessione");
        assert_eq!(
            requests.settle(&request, false),
            Some((operation("op-lost"), session.clone()))
        );

        // La gara: l'operazione è accettata e la decisione è in coda al
        // thread della connessione, ma l'hook se n'è andato e il thread
        // riferisce `Gone` senza averla scritta. Prima della correzione
        // l'operazione restava accettata per sempre.
        let request = open(&mut requests, &session, Instant::now());
        requests
            .accept(&request, operation("op-race"), false)
            .expect("connessione");
        assert_eq!(
            requests.find(&request),
            Some((session.clone(), View::Decided))
        );
        let event = gone(&request);
        assert_eq!(
            requests.on_connection(event),
            Some(Emission::Result(operation("op-race"), lost())),
            "l'operazione accettata riceve il suo esito"
        );
        // Una volta sola, e la richiesta è chiusa per sempre.
        assert_eq!(requests.on_connection(gone(&request)), None);
        assert_eq!(
            requests.find(&request),
            Some((session.clone(), View::Closed(ClosedReason::Resolved)))
        );
        assert!(
            requests
                .accept(&request, operation("op-again"), false)
                .is_none()
        );
        assert!(requests.resolve_session(&session, Applied).is_empty());
        assert!(requests.expire(Instant::now()).is_empty());
    }

    #[test]
    fn a_held_request_is_raised_only_after_the_discovery_that_reports_the_capabilities() {
        let mut requests = table(Duration::from_secs(2));
        let one = session("one");
        let other = session("two");
        let now = Instant::now();
        let a = open(&mut requests, &one, now);
        let b = open(&mut requests, &one, now);
        let c = open(&mut requests, &other, now);
        let (first, second, third) = (
            raised(&requests, &a, 1_000),
            raised(&requests, &b, 1_001),
            raised(&requests, &c, 1_002),
        );
        for (request, message) in [(&a, &first), (&b, &second), (&c, &third)] {
            requests.hold(message.clone());
            let (session_id, view) = requests.find(request).expect("conosciuta");
            assert_eq!(session_id, message.session_id);
            assert_eq!(view, View::Held, "{request}");
        }
        // L'hub non conosce queste richieste: una decisione non si accetta.
        for request in [&a, &b, &c] {
            assert!(
                requests
                    .accept(request, operation("op-early"), false)
                    .is_none()
            );
            assert_eq!(
                requests.find(request).map(|(_, view)| view),
                Some(View::Held)
            );
        }
        // La scadenza corre lo stesso: `expiresAtUnixMs` resta quello
        // dell'apertura.
        assert!(requests.time_to_next_deadline().is_some());
        // La discovery dell'altra sessione non libera queste.
        assert_eq!(
            requests.release(&other),
            vec![third],
            "nell'ordine di apertura"
        );
        assert!(requests.release(&other).is_empty());
        assert_eq!(
            requests.find(&c),
            Some((other.clone(), View::Open)),
            "ora l'hub la conosce"
        );
        // Le altre partono dopo la discovery che riporta le loro capability,
        // nell'ordine di apertura e con il messaggio dell'apertura.
        assert_eq!(requests.release(&one), vec![first.clone(), second.clone()]);
        assert!(requests.release(&one).is_empty());
        assert_eq!(requests.find(&a), Some((one.clone(), View::Open)));
        assert_eq!(requests.find(&b), Some((one.clone(), View::Open)));
        // Da qui valgono le regole di una richiesta aperta.
        assert!(requests.accept(&a, operation("op-a"), false).is_some());
        assert!(matches!(
            requests.on_connection(gone(&b)),
            Some(Emission::Resolved(_))
        ));
    }

    #[test]
    fn a_held_request_closes_without_a_resolution() {
        // Scadenza.
        let mut requests = table(Duration::from_millis(60));
        let session = session("one");
        let request = open(&mut requests, &session, Instant::now());
        requests.hold(raised(&requests, &request, 1_000));
        std::thread::sleep(Duration::from_millis(100));
        assert!(requests.expire(Instant::now()).is_empty());
        assert_eq!(
            requests.find(&request),
            Some((session.clone(), View::Closed(ClosedReason::Expired)))
        );
        assert!(requests.release(&session).is_empty());
        // Una decisione arrivata dopo si rifiuta come per ogni richiesta chiusa.
        assert!(
            requests
                .accept(&request, operation("op-late"), false)
                .is_none()
        );

        // L'hook se n'è andato: nessun `requestResolved`, la connessione è
        // già chiusa.
        let mut requests = table(Duration::from_secs(5));
        let request = open(&mut requests, &session, Instant::now());
        requests.hold(raised(&requests, &request, 1_000));
        assert_eq!(requests.on_connection(gone(&request)), None);
        assert_eq!(
            requests.find(&request),
            Some((session.clone(), View::Closed(ClosedReason::Resolved)))
        );
        assert!(requests.release(&session).is_empty());

        // Un segnale successivo dell'esecuzione: la connessione si chiude
        // senza decisione e senza `requestResolved`.
        let (stream, peer) = UnixStream::pair().expect("pair");
        let (reports, _receiver) = mpsc::channel();
        let request = requests
            .open(session.clone(), Instant::now(), digest(REF), |request_id| {
                Connection::spawn(stream, request_id, move |event| {
                    let _ = reports.send(event);
                })
                .ok()
            })
            .expect("identificatore")
            .expect("richiesta aperta");
        requests.hold(raised(&requests, &request, 1_000));
        assert!(requests.resolve_session(&session, Applied).is_empty());
        assert_eq!(
            requests.find(&request),
            Some((session.clone(), View::Closed(ClosedReason::Resolved)))
        );
        assert_closes(peer, "richiesta trattenuta chiusa da un segnale");
        assert!(requests.release(&session).is_empty());
        assert_eq!(requests.time_to_next_deadline(), None);
    }

    #[test]
    fn requests_of_a_vanished_session_are_dropped_without_a_resolution() {
        let mut requests = table(Duration::from_secs(5));
        let one = session("one");
        let other = session("two");
        let now = Instant::now();
        let a = open(&mut requests, &one, now);
        let b = open(&mut requests, &one, now);
        let held = open(&mut requests, &one, now);
        let c = open(&mut requests, &other, now);
        // Una richiesta di `one` è già decisa: la consegna deve completare;
        // un'altra è trattenuta e sparisce con la sessione.
        requests
            .accept(&b, operation("op-b"), false)
            .expect("connessione");
        requests.hold(raised(&requests, &held, 1_000));
        requests.drop_session(&one);
        assert_eq!(requests.find(&a), None, "abbandonata");
        assert_eq!(requests.find(&held), None, "trattenuta e abbandonata");
        assert_eq!(requests.find(&b), Some((one.clone(), View::Decided)));
        assert_eq!(requests.find(&c), Some((other.clone(), View::Open)));
        // Niente da emettere per la sessione abbandonata.
        assert!(requests.resolve_session(&one, Applied).is_empty());
        assert!(requests.expire(Instant::now()).is_empty());
        assert!(requests.release(&one).is_empty());
        // La decisione della richiesta abbandonata arriva troppo tardi.
        assert!(requests.accept(&a, operation("op-a"), false).is_none());
        // L'altra sessione è intatta.
        assert_eq!(
            requests.settle(&b, false),
            Some((operation("op-b"), one.clone()))
        );
        let closed = requests.resolve_session(&other, OutcomeUnknown);
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].request_id, c);
    }

    #[test]
    fn requests_close_in_the_order_of_opening() {
        // Abbastanza richieste, su due sessioni, perché l'ordine della mappa
        // non possa coincidere con quello di apertura per caso.
        let mut requests = table(Duration::from_secs(5));
        let one = session("one");
        let two = session("two");
        let now = Instant::now();
        let mut expected_one = Vec::new();
        let mut expected_two = Vec::new();
        let mut all = Vec::new();
        for index in 0..48 {
            let (session_id, expected) = if index % 3 == 0 {
                (&two, &mut expected_two)
            } else {
                (&one, &mut expected_one)
            };
            let request = open(&mut requests, session_id, now);
            expected.push(request.clone());
            all.push(request);
        }
        // Un segnale della prima sessione chiude le sue, nell'ordine in cui
        // sono state aperte; le trattenute seguono lo stesso ordine e non
        // compaiono.
        requests.hold(raised(&requests, &expected_one[1], 1_000));
        let mut announced = expected_one.clone();
        announced.remove(1);
        let closed = requests.resolve_session(&one, Applied);
        assert_eq!(
            closed
                .iter()
                .map(|close| close.request_id.clone())
                .collect::<Vec<_>>(),
            announced
        );
        // La scadenza chiude le altre, nello stesso ordine.
        let closed = requests.expire(now + Duration::from_secs(10));
        assert_eq!(
            closed
                .iter()
                .map(|close| close.request_id.clone())
                .collect::<Vec<_>>(),
            expected_two
        );
        assert!(
            all.iter()
                .all(|request| matches!(requests.find(request), Some((_, View::Closed(_)))))
        );
        assert_eq!(requests.time_to_next_deadline(), None);
    }

    #[test]
    fn an_approved_delivery_awaits_the_effect_that_then_applies_it() {
        let mut requests = table(Duration::from_secs(5));
        let session = session("one");
        let request = open(&mut requests, &session, Instant::now());
        requests
            .accept(&request, operation("op-1"), true)
            .expect("connessione");
        // La conferma dichiara l'esito ignoto e lascia la richiesta in attesa.
        assert_eq!(
            requests.on_connection(reported(&request, ConnectionOutcome::Confirmed)),
            Some(Emission::Result(
                operation("op-1"),
                OperationOutcome::OutcomeUnknown {
                    reason: UnknownOutcomeReason::RuntimeUnobservable,
                }
            ))
        );
        assert_eq!(
            requests.find(&request),
            Some((session.clone(), View::Closed(ClosedReason::Resolved))),
            "chiusa per le decisioni"
        );
        // L'effetto con la stessa impronta chiude con `applied`, una volta.
        assert_eq!(
            requests.note_effect(&session, &digest(REF)),
            Some(LocalClose {
                session_id: session.clone(),
                request_id: request.clone(),
                resolution: Applied,
            })
        );
        assert_eq!(requests.note_effect(&session, &digest(REF)), None);
        assert!(requests.accept(&request, operation("op-2"), true).is_none());
        assert_eq!(
            requests.find(&request),
            Some((session, View::Closed(ClosedReason::Resolved)))
        );
    }

    #[test]
    fn a_denied_or_unwritten_decision_never_awaits_an_effect() {
        for (allow, outcome) in [
            (false, ConnectionOutcome::Confirmed),
            (false, ConnectionOutcome::Unconfirmed),
            (true, ConnectionOutcome::Unwritten),
        ] {
            let mut requests = table(Duration::from_secs(5));
            let session = session("one");
            let request = open(&mut requests, &session, Instant::now());
            requests
                .accept(&request, operation("op"), allow)
                .expect("connessione");
            assert!(
                requests
                    .on_connection(reported(&request, outcome))
                    .is_some()
            );
            assert_eq!(
                requests.note_effect(&session, &digest(REF)),
                None,
                "allow={allow}, {outcome:?}"
            );
            assert_eq!(
                requests.find(&request),
                Some((session.clone(), View::Closed(ClosedReason::Resolved)))
            );
        }
    }

    #[test]
    fn an_effect_proves_only_the_oldest_matching_request() {
        let mut requests = table(Duration::from_secs(5));
        let session = session("one");
        let now = Instant::now();
        let first = open(&mut requests, &session, now);
        let second = open(&mut requests, &session, now);
        for (request, name) in [(&first, "op-1"), (&second, "op-2")] {
            requests
                .accept(request, operation(name), true)
                .expect("connessione");
            assert!(
                requests
                    .on_connection(reported(request, ConnectionOutcome::Confirmed))
                    .is_some()
            );
        }
        // Un solo evento chiude una sola richiesta: la più vecchia.
        let close = requests
            .note_effect(&session, &digest(REF))
            .expect("prima chiusura");
        assert_eq!(close.request_id, first);
        assert_eq!(close.resolution, Applied);
        let close = requests
            .note_effect(&session, &digest(REF))
            .expect("seconda chiusura");
        assert_eq!(close.request_id, second);
        // Esaurite le corrispondenze, un altro effetto non inventa nulla.
        assert_eq!(requests.note_effect(&session, &digest(REF)), None);
    }

    #[test]
    fn an_effect_with_another_digest_or_session_proves_nothing() {
        let mut requests = table(Duration::from_secs(5));
        let one = session("one");
        let other = session("two");
        let request = open(&mut requests, &one, Instant::now());
        requests
            .accept(&request, operation("op"), true)
            .expect("connessione");
        assert!(
            requests
                .on_connection(reported(&request, ConnectionOutcome::Confirmed))
                .is_some()
        );
        assert_eq!(requests.note_effect(&one, &digest(OTHER)), None);
        assert_eq!(requests.note_effect(&other, &digest(REF)), None);
        // L'impronta giusta, nella sessione giusta, chiude.
        assert_eq!(
            requests
                .note_effect(&one, &digest(REF))
                .map(|close| close.request_id),
            Some(request)
        );
    }

    #[test]
    fn an_effect_that_races_ahead_of_the_ack_is_not_remembered() {
        let mut requests = table(Duration::from_secs(5));
        let session = session("one");
        let request = open(&mut requests, &session, Instant::now());
        requests
            .accept(&request, operation("op"), true)
            .expect("connessione");
        // Ancora in consegna: l'effetto non si conserva.
        assert_eq!(requests.note_effect(&session, &digest(REF)), None);
        assert!(
            requests
                .on_connection(reported(&request, ConnectionOutcome::Confirmed))
                .is_some()
        );
        // Un effetto successivo alla conferma trova la richiesta in attesa.
        assert!(requests.note_effect(&session, &digest(REF)).is_some());
    }

    #[test]
    fn a_detach_or_a_vanished_session_abandons_the_awaiting_effect() {
        // `detach`: l'attesa si abbandona in silenzio, la richiesta resta
        // chiusa e un effetto successivo non corregge nulla.
        let mut requests = table(Duration::from_secs(5));
        let session = session("one");
        let request = open(&mut requests, &session, Instant::now());
        requests
            .accept(&request, operation("op"), true)
            .expect("connessione");
        assert!(
            requests
                .on_connection(reported(&request, ConnectionOutcome::Confirmed))
                .is_some()
        );
        requests.detach_session(&session);
        assert_eq!(requests.note_effect(&session, &digest(REF)), None);
        assert_eq!(
            requests.find(&request),
            Some((session.clone(), View::Closed(ClosedReason::Resolved)))
        );

        // Sessione sparita dalla discovery: la richiesta in attesa si
        // abbandona del tutto.
        let request = open(&mut requests, &session, Instant::now());
        requests
            .accept(&request, operation("op-2"), true)
            .expect("connessione");
        assert!(
            requests
                .on_connection(reported(&request, ConnectionOutcome::Confirmed))
                .is_some()
        );
        requests.drop_session(&session);
        assert_eq!(requests.find(&request), None);
        assert_eq!(requests.note_effect(&session, &digest(REF)), None);
    }

    #[test]
    fn transitions_refuse_a_request_in_the_wrong_state() {
        let mut requests = table(Duration::from_secs(5));
        let unknown = RequestId::new("cc-r-unknown").expect("id");
        assert!(requests.accept(&unknown, operation("op"), false).is_none());
        assert!(requests.settle(&unknown, false).is_none());
        assert_eq!(requests.on_connection(gone(&unknown)), None);
        assert!(requests.release(&session("one")).is_empty());

        let session = session("one");
        let request = open(&mut requests, &session, Instant::now());
        // Una richiesta aperta non ha alcuna consegna da chiudere.
        assert!(requests.settle(&request, false).is_none());
        assert_eq!(requests.find(&request), Some((session, View::Open)));
    }

    #[test]
    fn closures_are_remembered_up_to_a_bound() {
        let mut requests = table(Duration::from_secs(5));
        let session = session("one");
        let ids: Vec<RequestId> = (0..REMEMBERED_CLOSURES + 10)
            .map(|index| RequestId::new(format!("cc-r-{index}")).expect("id"))
            .collect();
        for (sequence, id) in ids.iter().enumerate() {
            requests.records.insert(
                id.clone(),
                Record {
                    session_id: session.clone(),
                    sequence: sequence as u64,
                    action: digest(REF),
                    status: Status::Closed(ClosedReason::Resolved),
                },
            );
            requests.remember(id.clone());
        }
        // Le chiusure più vecchie si dimenticano, le più recenti restano.
        for id in &ids[..10] {
            assert_eq!(requests.find(id), None, "{id}");
        }
        for id in &ids[10..] {
            assert_eq!(
                requests.find(id),
                Some((session.clone(), View::Closed(ClosedReason::Resolved))),
                "{id}"
            );
        }
        assert_eq!(requests.records.len(), REMEMBERED_CLOSURES);
    }
}
