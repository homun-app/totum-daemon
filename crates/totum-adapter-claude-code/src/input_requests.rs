//! Le richieste di input aperte verso il canale di Claude Code (M6.1).
//!
//! Una richiesta di input non ha una connessione dell'hook da tenere aperta:
//! è l'hub che, dopo aver ricevuto `requestRaised`, invia una `reply` con il
//! testo. L'adapter la consegna al canale della sessione
//! (`channel_socket`) e attende un esito breve:
//!
//! ```text
//!   trattenuta ──requestRaised──▶ aperta ──reply──▶ decisa ──esito del canale──▶ chiusa
//!        │                          │                  │
//!        │ in silenzio              │ con `requestResolved`: un segnale locale,
//!        └────────▶ chiusa ◀────────┘   la chiusura del canale, la scadenza
//! ```
//!
//! - **trattenuta**: appena aperta, se l'ultimo risultato di discovery non ha
//!   ancora riportato all'hub `receiveInput` e `reply` per la sessione; parte
//!   con [`InputRequests::release`], subito dopo il risultato che le riporta,
//!   e se si chiude prima l'hub non ne sa nulla;
//! - **aperta**: l'hub la conosce e attende una `reply`; si chiude localmente
//!   con `requestResolved` se arriva un segnale della stessa esecuzione che
//!   prova la fine dell'attesa, se il canale si chiude e (alla scadenza della
//!   decisione) con esito incerto; al `detach` e alla scomparsa si chiude in
//!   silenzio;
//! - **decisa**: la `reply` è in consegna al canale; l'operazione riceve
//!   sempre un esito — `succeeded` se il canale ha scritto il testo e un
//!   effetto osservabile lo conferma entro `--input-confirm-ms`, altrimenti
//!   `outcomeUnknown` con il motivo dell'incertezza, oppure `failed` quando
//!   il testo non è mai partito;
//! - **chiusa**: resta ricordata per rifiutare le decisioni tardive.
//!
//! Più richieste che si chiudono insieme, o che partono insieme dopo una
//! discovery, seguono l'ordine di apertura. Le funzioni sono pure rispetto
//! all'I/O della superficie C: restituiscono ciò che l'adapter deve emettere.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::time::{Duration, Instant};

use totum_contract::error::ErrorCode;
use totum_contract::ids::{InvalidValue, OperationId, RequestId, SessionId};
use totum_contract::surface_b::{ActionDigest, RequestKind, StructuredAction};
use totum_contract::surface_c::{
    OperationOutcome, RequestRaised, RequestResolution, UnknownOutcomeReason,
};

use crate::action;
use crate::requests::{ClosedReason, Emission, LocalClose, View};

/// Chiusure ricordate, dalle più recenti: bastano a rifiutare una decisione
/// che arriva tardi e non possono crescere con la vita del processo.
const REMEMBERED_CLOSURES: usize = 256;

/// Prefisso dell'identificatore di una richiesta di input.
const REQUEST_PREFIX: &str = "cc-i";

/// Descrizione fissa: per l'utente è sempre lo stesso evento, e nessun testo
/// del terminale attraversa il canale.
const DESCRIPTION: &str = "Claude Code attende un input";

/// Attesa massima dell'esito di una consegna dopo l'accettazione: oltre,
/// l'esito è incerto (`runtimeUnobservable`) e non si attende altro. Vale per
/// il canale di M6.1; il resume di M6.2 usa la finestra del proprio trasporto
/// (`resume::OUTCOME_BUDGET`), perché il sender può vivere più a lungo.
pub(crate) const OUTCOME_BUDGET: Duration = Duration::from_secs(2);

#[derive(Debug)]
enum Phase {
    /// La cornice `deliver` è stata inviata e si attende l'esito del canale.
    /// `effect` ricorda se un segnale osservabile è già arrivato prima
    /// dell'esito: in quel caso il consumo è già provato.
    AwaitingOutcome { deadline: Instant, effect: bool },
    /// Il canale ha scritto il testo: si attende un segnale che ne provi il
    /// consumo entro `--input-confirm-ms`.
    AwaitingEffect { deadline: Instant },
}

#[derive(Debug)]
enum Status {
    Open {
        deadline: Instant,
        /// Il `requestRaised` di una richiesta trattenuta; `None` quando
        /// l'hub la conosce già.
        held: Option<RequestRaised>,
    },
    Decided {
        operation_id: OperationId,
        phase: Phase,
    },
    Closed(ClosedReason),
}

#[derive(Debug)]
struct Record {
    session_id: SessionId,
    /// Identificativo della conversazione Claude Code: lega la richiesta al
    /// canale da cui parte la `reply`.
    cc_session_id: String,
    /// Esecuzione a cui appartiene: una sola richiesta aperta per coppia.
    pid: u32,
    /// Numero d'ordine dell'apertura: le emissioni seguono questo, mai
    /// l'ordine della mappa.
    sequence: u64,
    status: Status,
}

/// Le richieste di input della vita del processo dell'adapter.
#[derive(Debug)]
pub(crate) struct InputRequests {
    timeout: Duration,
    confirm: Duration,
    next: u64,
    records: HashMap<RequestId, Record>,
    remembered: VecDeque<RequestId>,
}

impl InputRequests {
    /// `timeout` è la scadenza della decisione (la stessa delle approvazioni);
    /// `confirm` è il tempo concesso a un effetto osservabile dopo la
    /// scrittura del testo.
    pub(crate) fn new(timeout: Duration, confirm: Duration) -> Self {
        Self {
            timeout,
            confirm,
            next: 0,
            records: HashMap::new(),
            remembered: VecDeque::new(),
        }
    }

    /// Apre una richiesta per `session_id`, con un identificatore nuovo per la
    /// vita del processo. `None` senza apertura se l'esecuzione (`cc_session_id`,
    /// `pid`) ha già una richiesta aperta o trattenuta: un secondo
    /// `idle_prompt` mentre la prima attende non ne apre un'altra.
    pub(crate) fn open(
        &mut self,
        session_id: SessionId,
        cc_session_id: &str,
        pid: u32,
        revision: u64,
        opened: Instant,
        expires_at_unix_ms: u64,
    ) -> Result<Option<RequestRaised>, InvalidValue> {
        let busy = self.records.values().any(|record| {
            record.cc_session_id == cc_session_id
                && record.pid == pid
                && matches!(record.status, Status::Open { .. })
        });
        if busy {
            return Ok(None);
        }
        let Some(deadline) = opened.checked_add(self.timeout) else {
            return Ok(None);
        };
        self.next += 1;
        let request_id = RequestId::new(format!("{REQUEST_PREFIX}-{pid}-{}", self.next))?;
        let raised = RequestRaised {
            session_id: session_id.clone(),
            session_revision: revision,
            request_id: request_id.clone(),
            kind: RequestKind::Input,
            action: StructuredAction {
                description: DESCRIPTION.to_owned(),
                digest: ActionDigest::new(digest(cc_session_id))?,
            },
            explanation: None,
            expires_at_unix_ms: Some(expires_at_unix_ms),
            reported_risk: None,
        };
        self.records.insert(
            request_id,
            Record {
                session_id,
                cc_session_id: cc_session_id.to_owned(),
                pid,
                sequence: self.next,
                status: Status::Open {
                    deadline,
                    held: None,
                },
            },
        );
        Ok(Some(raised))
    }

    /// Trattiene una richiesta appena aperta: l'hub non la conosce finché una
    /// discovery non gli riporta `receiveInput` e `reply`. Se nel frattempo
    /// arriva una `reply` non può corrispondere a questa richiesta, e se si
    /// chiude non c'è alcun `requestResolved` da emettere.
    pub(crate) fn hold(&mut self, raised: RequestRaised) {
        if let Some(record) = self.records.get_mut(&raised.request_id)
            && let Status::Open { held, .. } = &mut record.status
        {
            *held = Some(raised);
        }
    }

    /// Le richieste trattenute delle sessioni che la discovery ha appena
    /// riportato all'hub con `receiveInput` e `reply`, nell'ordine di
    /// apertura: partono subito dopo il risultato. Da quel momento l'hub le
    /// conosce.
    pub(crate) fn release(&mut self, reported: &BTreeSet<SessionId>) -> Vec<RequestRaised> {
        let held: Vec<RequestId> = self
            .open_in_order()
            .into_iter()
            .filter(|(_, record)| {
                reported.contains(&record.session_id)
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
            Status::Closed(reason) => View::Closed(*reason),
        };
        Some((record.session_id.clone(), view))
    }

    /// Tempo che manca alla scadenza più urgente: quella della decisione di
    /// una richiesta aperta oppure quella dell'esito di una decisa.
    pub(crate) fn time_to_next_deadline(&self) -> Option<Duration> {
        self.records
            .values()
            .filter_map(|record| {
                let deadline = match &record.status {
                    Status::Open { deadline, .. } => deadline,
                    Status::Decided { phase, .. } => match phase {
                        Phase::AwaitingOutcome { deadline, .. } => deadline,
                        Phase::AwaitingEffect { deadline } => deadline,
                    },
                    Status::Closed(_) => return None,
                };
                Some(deadline.saturating_duration_since(Instant::now()))
            })
            .min()
    }

    /// Chiude le richieste la cui scadenza è passata a `now`, nell'ordine di
    /// apertura. Una richiesta aperta si chiude con esito incerto e
    /// `requestResolved` (una trattenuta senza); una decisa riceve l'esito
    /// incerto che le spetta.
    pub(crate) fn expire(&mut self, now: Instant) -> Vec<Emission> {
        let due: Vec<RequestId> = self
            .open_in_order()
            .into_iter()
            .filter_map(|(request, record)| {
                let expired = match &record.status {
                    Status::Open { deadline, .. } => *deadline <= now,
                    Status::Decided { phase, .. } => match phase {
                        Phase::AwaitingOutcome { deadline, .. } => *deadline <= now,
                        Phase::AwaitingEffect { deadline } => *deadline <= now,
                    },
                    Status::Closed(_) => false,
                };
                expired.then(|| request.clone())
            })
            .collect();
        due.into_iter()
            .filter_map(|request| self.expire_one(&request))
            .collect()
    }

    /// Applica un segnale dell'esecuzione (`cc_session_id`, `pid`).
    ///
    /// `closes` chiude localmente una richiesta ancora aperta: è un'attività
    /// successiva del runtime che prova la fine dell'attesa (`UserPromptSubmit`,
    /// `PreToolUse`, `PermissionRequest`, `Stop`, …). `effect` prova invece che
    /// il testo consegnato è stato consumato (`INPUT_EFFECTS`): se arriva
    /// mentre la consegna è in corso, la decisione è già `succeeded` quando
    /// il canale riferisce di aver scritto.
    pub(crate) fn note_signal(
        &mut self,
        cc_session_id: &str,
        pid: u32,
        closes: bool,
        effect: bool,
    ) -> Vec<Emission> {
        let matched: Vec<RequestId> = self
            .open_in_order()
            .into_iter()
            .filter(|(_, record)| record.cc_session_id == cc_session_id && record.pid == pid)
            .map(|(request, _)| request.clone())
            .collect();
        matched
            .into_iter()
            .filter_map(|request| {
                if closes
                    && let Some(close) =
                        self.resolve(&request, RequestResolution::Applied, ClosedReason::Resolved)
                {
                    return Some(Emission::Resolved(close));
                }
                if effect {
                    return self.note_effect(&request);
                }
                None
            })
            .collect()
    }

    /// Un effetto osservabile per una richiesta decisa: se la consegna è
    /// ancora in corso vale alla scrittura, altrimenti chiude subito.
    fn note_effect(&mut self, request: &RequestId) -> Option<Emission> {
        match self.records.get(request).map(|record| &record.status) {
            Some(Status::Decided {
                phase: Phase::AwaitingOutcome { .. },
                ..
            }) => {
                if let Some(record) = self.records.get_mut(request)
                    && let Status::Decided { phase, .. } = &mut record.status
                    && let Phase::AwaitingOutcome { effect, .. } = phase
                {
                    *effect = true;
                }
                None
            }
            Some(Status::Decided {
                phase: Phase::AwaitingEffect { .. },
                ..
            }) => self.succeed(request),
            _ => None,
        }
    }

    /// L'hub ha deciso: la richiesta lascia lo stato aperto e attende l'esito
    /// della consegna, per `budget` al massimo. Restituisce la conversazione a
    /// cui consegnare la `reply`; `None` se la richiesta non era aperta e già
    /// segnalata.
    pub(crate) fn accept(
        &mut self,
        request: &RequestId,
        operation_id: OperationId,
        now: Instant,
        budget: Duration,
    ) -> Option<String> {
        let record = self.records.get_mut(request)?;
        match std::mem::replace(&mut record.status, Status::Closed(ClosedReason::Resolved)) {
            Status::Open { held: None, .. } => {
                let cc_session_id = record.cc_session_id.clone();
                record.status = Status::Decided {
                    operation_id,
                    phase: Phase::AwaitingOutcome {
                        deadline: now.checked_add(budget).unwrap_or(now),
                        effect: false,
                    },
                };
                Some(cc_session_id)
            }
            other => {
                record.status = other;
                None
            }
        }
    }

    /// Il canale ha scritto il testo. Se un effetto osservabile era già
    /// arrivato la decisione è `succeeded`; altrimenti si attende un effetto
    /// entro `--input-confirm-ms` dalla scrittura.
    pub(crate) fn note_written(&mut self, request: &RequestId, now: Instant) -> Option<Emission> {
        let effect = match self.records.get(request).map(|record| &record.status) {
            Some(Status::Decided {
                phase: Phase::AwaitingOutcome { effect, .. },
                ..
            }) => *effect,
            _ => return None,
        };
        if effect {
            return self.succeed(request);
        }
        let deadline = now.checked_add(self.confirm).unwrap_or(now);
        let record = self.records.get_mut(request)?;
        if let Status::Decided { phase, .. } = &mut record.status {
            *phase = Phase::AwaitingEffect { deadline };
        }
        None
    }

    /// Il canale ha rifiutato il testo: non è arrivato alla sessione.
    pub(crate) fn note_refused(&mut self, request: &RequestId) -> Option<Emission> {
        self.fail(
            request,
            "the channel refused the text before it reached the session",
        )
    }

    /// La cornice non è mai stata scritta: la connessione si è chiusa prima.
    pub(crate) fn note_unwritten(&mut self, request: &RequestId) -> Option<Emission> {
        self.fail(
            request,
            "the channel connection was closed before the frame was written",
        )
    }

    /// Il sender del resume non ha consegnato il testo (M6.2): è uscito senza
    /// la riga di consegna, oppure non è stato avviato. Come `note_refused`,
    /// vale solo per una decisione ancora in attesa dell'esito.
    pub(crate) fn note_undelivered(&mut self, request: &RequestId) -> Option<Emission> {
        self.fail(request, "the resume sender did not deliver the text")
    }

    /// L'esecuzione (`cc_session_id`, `pid`) di una richiesta, se nota: lega
    /// la `reply` alla sessione background da riprendere (M6.2).
    pub(crate) fn execution_of(&self, request: &RequestId) -> Option<(String, u32)> {
        let record = self.records.get(request)?;
        Some((record.cc_session_id.clone(), record.pid))
    }

    /// Il canale di una conversazione si è chiuso.
    ///
    /// Le richieste aperte e note all'hub si chiudono subito con
    /// `requestResolved` (il canale è andato via: l'attesa è finita); quelle
    /// trattenute in silenzio, come al `detach`. Una consegna ancora senza
    /// esito diventa `connectionLost`; una già scritta resta in attesa del suo
    /// effetto, che non può più arrivare e scade.
    pub(crate) fn note_channel_closed(&mut self, cc_session_id: &str) -> Vec<Emission> {
        let matched: Vec<RequestId> = self
            .open_in_order()
            .into_iter()
            .filter(|(_, record)| record.cc_session_id == cc_session_id)
            .map(|(request, _)| request.clone())
            .collect();
        matched
            .into_iter()
            .filter_map(|request| {
                if let Some(close) =
                    self.resolve(&request, RequestResolution::Applied, ClosedReason::Resolved)
                {
                    return Some(Emission::Resolved(close));
                }
                if let Some(emission) = self.lost(&request) {
                    return Some(emission);
                }
                self.close(&request, ClosedReason::Resolved);
                None
            })
            .collect()
    }

    /// Chiude in silenzio le richieste aperte di una sessione al suo `detach`,
    /// trattenute comprese: l'hub l'ha già tolta dai collegati.
    pub(crate) fn detach_session(&mut self, session_id: &SessionId) {
        for request in self.open_of(session_id) {
            self.close(&request, ClosedReason::Resolved);
        }
    }

    /// Abbandona le richieste ancora aperte di una sessione che la discovery
    /// non elenca più: le richieste già decise completano la consegna.
    pub(crate) fn drop_session(&mut self, session_id: &SessionId) {
        self.records.retain(|_, record| {
            !(record.session_id == *session_id && matches!(record.status, Status::Open { .. }))
        });
    }

    /// Chiude, con `requestResolved`, le richieste aperte e note all'hub delle
    /// sessioni che il risultato di discovery in partenza non dichiara più con
    /// `receiveInput` e `reply`: l'hub deve apprenderlo prima del risultato.
    /// Una trattenuta si chiude in silenzio.
    pub(crate) fn close_unannounced(&mut self, reported: &BTreeSet<SessionId>) -> Vec<LocalClose> {
        let unannounced: Vec<RequestId> = self
            .open_in_order()
            .into_iter()
            .filter(|(_, record)| !reported.contains(&record.session_id))
            .map(|(request, _)| request.clone())
            .collect();
        unannounced
            .into_iter()
            .filter_map(|request| {
                self.resolve(&request, RequestResolution::Applied, ClosedReason::Resolved)
            })
            .collect()
    }

    /// Una richiesta aperta o decisa la cui scadenza è passata.
    fn expire_one(&mut self, request: &RequestId) -> Option<Emission> {
        let reason = match self.records.get(request).map(|record| &record.status) {
            Some(Status::Open { .. }) => None,
            Some(Status::Decided { phase, .. }) => Some(match phase {
                Phase::AwaitingOutcome { .. } => UnknownOutcomeReason::RuntimeUnobservable,
                Phase::AwaitingEffect { .. } => UnknownOutcomeReason::NoAcknowledgement,
            }),
            _ => return None,
        };
        match reason {
            None => self
                .resolve(
                    request,
                    RequestResolution::OutcomeUnknown,
                    ClosedReason::Expired,
                )
                .map(Emission::Resolved),
            Some(reason) => self.settle(request, OperationOutcome::OutcomeUnknown { reason }),
        }
    }

    /// La decisione è `succeeded`: il testo è stato scritto e l'effetto
    /// osservabile lo conferma. Vale una volta sola.
    fn succeed(&mut self, request: &RequestId) -> Option<Emission> {
        self.settle(request, OperationOutcome::Succeeded { summary: None })
    }

    /// La consegna è fallita prima di raggiungere la sessione. Vale solo per
    /// una decisione ancora in attesa dell'esito: un `refused` o un `unwritten`
    /// fuori ordine, dopo `written`, non riscrive una consegna già avvenuta.
    fn fail(&mut self, request: &RequestId, detail: &str) -> Option<Emission> {
        let record = self.records.get(request)?;
        if !matches!(
            record.status,
            Status::Decided {
                phase: Phase::AwaitingOutcome { .. },
                ..
            }
        ) {
            return None;
        }
        let error = totum_contract::error::ProtocolError::new(ErrorCode::TargetUnavailable, false)
            .with_detail(detail);
        self.settle(request, OperationOutcome::Failed { error })
    }

    /// Una consegna in corso senza esito: il canale è andato via.
    fn lost(&mut self, request: &RequestId) -> Option<Emission> {
        let record = self.records.get(request)?;
        if !matches!(
            record.status,
            Status::Decided {
                phase: Phase::AwaitingOutcome { .. },
                ..
            }
        ) {
            return None;
        }
        self.settle(
            request,
            OperationOutcome::OutcomeUnknown {
                reason: UnknownOutcomeReason::ConnectionLost,
            },
        )
    }

    /// Chiude una richiesta decisa con l'esito `outcome` e la restituisce
    /// all'hub; `None` se non era decisa.
    fn settle(&mut self, request: &RequestId, outcome: OperationOutcome) -> Option<Emission> {
        let record = self.records.get_mut(request)?;
        match std::mem::replace(&mut record.status, Status::Closed(ClosedReason::Resolved)) {
            Status::Decided { operation_id, .. } => {
                self.remember(request.clone());
                Some(Emission::Result(operation_id, outcome))
            }
            other => {
                record.status = other;
                None
            }
        }
    }

    /// Le richieste aperte — trattenute o già segnalate — nell'ordine di
    /// apertura; una decisa non lo è più e non compare: le emissioni per più
    /// richieste alla volta seguono quest'ordine.
    fn open_in_order(&self) -> Vec<(&RequestId, &Record)> {
        let mut open: Vec<(&RequestId, &Record)> = self
            .records
            .iter()
            .filter(|(_, record)| {
                matches!(record.status, Status::Open { .. } | Status::Decided { .. })
            })
            .collect();
        open.sort_unstable_by_key(|(_, record)| record.sequence);
        open
    }

    /// Le richieste ancora aperte di una sessione, nell'ordine di apertura.
    fn open_of(&self, session_id: &SessionId) -> Vec<RequestId> {
        self.open_in_order()
            .into_iter()
            .filter(|(_, record)| {
                record.session_id == *session_id && matches!(record.status, Status::Open { .. })
            })
            .map(|(request, _)| request.clone())
            .collect()
    }

    /// Chiude una richiesta aperta e restituisce la sua sessione quando l'hub
    /// la conosceva; `None` se non era aperta o era trattenuta.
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
    /// trattenuta.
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

/// L'impronta di una richiesta di input: SHA-256 di `"input\n"` più
/// l'identificativo della conversazione Claude Code, in esadecimale
/// minuscolo. Non dipende da alcun testo del terminale.
pub(crate) fn digest(cc_session_id: &str) -> String {
    let mut bytes = Vec::with_capacity("input\n".len() + cc_session_id.len());
    bytes.extend_from_slice(b"input\n");
    bytes.extend_from_slice(cc_session_id.as_bytes());
    action::sha256_hex(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use totum_contract::surface_c::RequestResolution::{Applied, OutcomeUnknown};

    const S1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";
    const S2: &str = "5d1e8f3a-2b4c-4d6e-8f0a-3c5e7a9b1d02";
    const DIGEST: &str = "4c15ffabd3a257f1f1fbcfd84eb5a4e0e9ba6042cc7aec7e8cd991aa8dd0326f";

    fn session(name: &str) -> SessionId {
        SessionId::new(format!("cc:{name}:1:1")).expect("sessione")
    }

    fn operation(name: &str) -> OperationId {
        OperationId::new(name).expect("operazione")
    }

    fn table() -> InputRequests {
        InputRequests::new(Duration::from_secs(60), Duration::from_millis(300))
    }

    /// Apre una richiesta e la trattiene: l'hub non la conosce ancora.
    fn held(requests: &mut InputRequests, session_id: &SessionId, cc: &str, pid: u32) -> RequestId {
        let raised = requests
            .open(session_id.clone(), cc, pid, 1, Instant::now(), 7_000)
            .expect("identificatore")
            .expect("richiesta aperta");
        requests.hold(raised.clone());
        raised.request_id
    }

    /// Apre una richiesta e la segnala all'hub con la discovery.
    fn announced(
        requests: &mut InputRequests,
        session_id: &SessionId,
        cc: &str,
        pid: u32,
    ) -> RequestId {
        let request = held(requests, session_id, cc, pid);
        requests.release(&reported(session_id));
        request
    }

    fn reported(session_id: &SessionId) -> BTreeSet<SessionId> {
        BTreeSet::from([session_id.clone()])
    }

    fn settled(emission: Option<Emission>) -> (OperationId, OperationOutcome) {
        match emission {
            Some(Emission::Result(operation_id, outcome)) => (operation_id, outcome),
            other => panic!("atteso un esito, trovato {other:?}"),
        }
    }

    fn local_close(emission: &Emission) -> (&SessionId, &RequestId, RequestResolution) {
        match emission {
            Emission::Resolved(close) => (&close.session_id, &close.request_id, close.resolution),
            other => panic!("attesa una chiusura, trovata {other:?}"),
        }
    }

    #[test]
    fn the_digest_is_the_documented_reference() {
        assert_eq!(digest(S1), DIGEST);
        assert_ne!(digest(S1), digest(S2));
    }

    #[test]
    fn a_raised_request_names_the_input_and_nothing_else() {
        let mut requests = table();
        let session_id = session("s");
        let raised = requests
            .open(session_id.clone(), S1, 4242, 7, Instant::now(), 7_000)
            .expect("identificatore")
            .expect("richiesta");
        assert_eq!(raised.session_id, session_id);
        assert_eq!(raised.session_revision, 7);
        assert_eq!(raised.kind, RequestKind::Input);
        assert_eq!(raised.action.description, DESCRIPTION);
        assert_eq!(raised.action.digest.as_str(), DIGEST);
        assert_eq!(raised.explanation, None);
        assert_eq!(raised.reported_risk, None);
        assert_eq!(raised.expires_at_unix_ms, Some(7_000));
        // L'identificatore porta il PID dell'esecuzione, non quello
        // dell'adapter.
        let suffix = raised
            .request_id
            .as_str()
            .strip_prefix("cc-i-4242-")
            .expect("prefisso");
        assert!(suffix.parse::<u64>().is_ok(), "{suffix}");
        assert_eq!(
            requests.find(&raised.request_id),
            Some((session_id, View::Open))
        );
    }

    #[test]
    fn one_request_per_execution_is_open_at_a_time() {
        let mut requests = table();
        let session_id = session("s");
        let first = announced(&mut requests, &session_id, S1, 4242);
        // Un secondo `idle_prompt` non apre nulla, trattenuta compresa.
        assert!(
            requests
                .open(session_id.clone(), S1, 4242, 2, Instant::now(), 7_000)
                .expect("identificatore")
                .is_none()
        );
        // Decide la prima: da lì una richiesta nuova può aprirsi.
        requests.accept(&first, operation("op-1"), Instant::now(), OUTCOME_BUDGET);
        assert!(
            requests
                .open(session_id.clone(), S1, 4242, 3, Instant::now(), 7_000)
                .expect("identificatore")
                .is_some()
        );
        // Un'altra esecuzione (PID diverso) resta indipendente.
        assert!(
            requests
                .open(session_id, S1, 7, 3, Instant::now(), 7_000)
                .expect("identificatore")
                .is_some()
        );
    }

    #[test]
    fn a_held_request_is_released_only_by_the_result_that_reports_input() {
        let mut requests = table();
        let session_id = session("s");
        let raised = requests
            .open(session_id.clone(), S1, 4242, 1, Instant::now(), 7_000)
            .expect("identificatore")
            .expect("richiesta");
        requests.hold(raised.clone());
        assert_eq!(
            requests.find(&raised.request_id),
            Some((session_id.clone(), View::Held))
        );
        // Un risultato per un'altra sessione non la rilascia.
        assert!(requests.release(&reported(&session("other"))).is_empty());
        assert_eq!(
            requests.release(&reported(&session_id)),
            vec![raised.clone()]
        );
        assert_eq!(
            requests.find(&raised.request_id),
            Some((session_id, View::Open))
        );
        // Una seconda release non ripete il messaggio.
        assert!(requests.release(&reported(&session("s"))).is_empty());
    }

    #[test]
    fn a_held_request_closes_without_a_request_resolved() {
        let mut requests = table();
        let session_id = session("s");
        let raised = requests
            .open(session_id.clone(), S1, 4242, 1, Instant::now(), 7_000)
            .expect("identificatore")
            .expect("richiesta");
        requests.hold(raised.clone());
        // Un segnale che chiude, la chiusura del canale, il detach e la
        // scadenza di una trattenuta non emettono nulla.
        assert!(requests.note_signal(S1, 4242, true, false).is_empty());
        assert!(requests.note_channel_closed(S1).is_empty());
        requests.detach_session(&session_id);
        assert!(
            requests
                .expire(Instant::now() + Duration::from_secs(120))
                .is_empty()
        );
        assert_eq!(
            requests.find(&raised.request_id),
            Some((session_id, View::Closed(ClosedReason::Resolved)))
        );
    }

    #[test]
    fn a_local_close_reaches_the_hub_and_the_deadline_is_reported_expired() {
        let mut requests = table();
        let session_id = session("s");
        let raised = announced(&mut requests, &session_id, S1, 4242);
        let emissions = requests.note_signal(S1, 4242, true, false);
        assert_eq!(emissions.len(), 1);
        let (closed_session, closed_request, resolution) = local_close(&emissions[0]);
        assert_eq!(*closed_session, session_id);
        assert_eq!(*closed_request, raised);
        assert_eq!(resolution, Applied);
        assert_eq!(
            requests.find(&raised),
            Some((session_id.clone(), View::Closed(ClosedReason::Resolved)))
        );

        // La scadenza di una richiesta aperta è incerta e si rifiuta con
        // `requestExpired`.
        let expired = announced(&mut requests, &session_id, S1, 4242);
        let emissions = requests.expire(Instant::now() + Duration::from_secs(120));
        assert_eq!(emissions.len(), 1);
        let (_, closed_request, resolution) = local_close(&emissions[0]);
        assert_eq!(*closed_request, expired);
        assert_eq!(resolution, OutcomeUnknown);
        assert_eq!(
            requests.find(&expired),
            Some((session_id, View::Closed(ClosedReason::Expired)))
        );
        assert_eq!(ClosedReason::Expired.rejection(), ErrorCode::RequestExpired);
    }

    #[test]
    fn only_the_first_reply_is_accepted() {
        let mut requests = table();
        let session_id = session("s");
        let raised = announced(&mut requests, &session_id, S1, 4242);
        let now = Instant::now();
        assert_eq!(
            requests.accept(&raised, operation("op-1"), now, OUTCOME_BUDGET),
            Some(S1.to_owned())
        );
        // Decisa: una seconda `reply` arriva troppo tardi e non consegna.
        assert_eq!(
            requests.accept(&raised, operation("op-2"), now, OUTCOME_BUDGET),
            None
        );
        assert_eq!(requests.find(&raised), Some((session_id, View::Decided)));
        // Una richiesta trattenuta non si può decidere: l'hub non la conosce.
        let hidden = held(&mut requests, &session("t"), S2, 9);
        assert!(
            requests
                .accept(&hidden, operation("op-3"), now, OUTCOME_BUDGET)
                .is_none()
        );
    }

    #[test]
    fn a_written_text_needs_an_effect_within_the_confirmation_budget() {
        let mut requests = table();
        let session_id = session("s");
        let raised = announced(&mut requests, &session_id, S1, 4242);
        let now = Instant::now();
        requests.accept(&raised, operation("op-1"), now, OUTCOME_BUDGET);
        // Scritto: resta in attesa dell'effetto per `confirm`.
        assert_eq!(requests.note_written(&raised, now), None);
        assert!(requests.expire(now + Duration::from_millis(299)).is_empty());
        let (operation_id, outcome) = settled(
            requests
                .expire(now + Duration::from_millis(300))
                .into_iter()
                .next(),
        );
        assert_eq!(operation_id, operation("op-1"));
        assert_eq!(
            outcome,
            OperationOutcome::OutcomeUnknown {
                reason: UnknownOutcomeReason::NoAcknowledgement
            }
        );

        // Scritto e confermato: `succeeded`, senza riepilogo, una volta sola.
        let confirmed = announced(&mut requests, &session("t"), S1, 4243);
        let now = Instant::now();
        requests.accept(&confirmed, operation("op-2"), now, OUTCOME_BUDGET);
        requests.note_written(&confirmed, now);
        let emissions = requests.note_signal(S1, 4243, false, true);
        assert_eq!(emissions.len(), 1);
        let (operation_id, outcome) = settled(emissions.into_iter().next());
        assert_eq!(operation_id, operation("op-2"));
        assert_eq!(outcome, OperationOutcome::Succeeded { summary: None });
        // La chiusura è ricordata: non arriva un secondo esito.
        assert!(requests.note_written(&confirmed, now).is_none());
        assert!(requests.note_signal(S1, 4243, false, true).is_empty());
    }

    #[test]
    fn an_effect_before_the_written_outcome_already_counts() {
        let mut requests = table();
        let session_id = session("s");
        let raised = announced(&mut requests, &session_id, S1, 4242);
        let now = Instant::now();
        requests.accept(&raised, operation("op-1"), now, OUTCOME_BUDGET);
        // Un effetto arriva mentre la consegna è ancora in corso: nessun esito
        // finché il canale non riferisce di aver scritto.
        assert!(requests.note_signal(S1, 4242, false, true).is_empty());
        let (_, outcome) = settled(requests.note_written(&raised, now));
        assert_eq!(outcome, OperationOutcome::Succeeded { summary: None });
    }

    #[test]
    fn a_refused_or_unwritten_text_fails_as_target_unavailable() {
        for refused in [true, false] {
            let mut requests = table();
            let session_id = session("s");
            let raised = announced(&mut requests, &session_id, S1, 4242);
            requests.accept(&raised, operation("op-1"), Instant::now(), OUTCOME_BUDGET);
            let emission = if refused {
                requests.note_refused(&raised)
            } else {
                requests.note_unwritten(&raised)
            };
            let (operation_id, outcome) = settled(emission);
            assert_eq!(operation_id, operation("op-1"));
            let OperationOutcome::Failed { error } = outcome else {
                panic!("atteso un fallimento, trovato {outcome:?}");
            };
            assert_eq!(error.code, ErrorCode::TargetUnavailable);
            assert!(!error.retryable);
        }
    }

    #[test]
    fn a_channel_that_goes_away_leaves_the_outcome_uncertain() {
        let mut requests = table();
        let session_id = session("s");
        let raised = announced(&mut requests, &session_id, S1, 4242);
        requests.accept(&raised, operation("op-1"), Instant::now(), OUTCOME_BUDGET);
        let (operation_id, outcome) = settled(requests.note_channel_closed(S1).into_iter().next());
        assert_eq!(operation_id, operation("op-1"));
        assert_eq!(
            outcome,
            OperationOutcome::OutcomeUnknown {
                reason: UnknownOutcomeReason::ConnectionLost
            }
        );

        // Nessuna risposta entro il budget: incerto per runtime non
        // osservabile.
        let silent = announced(&mut requests, &session("t"), S2, 9);
        let now = Instant::now();
        requests.accept(&silent, operation("op-2"), now, OUTCOME_BUDGET);
        assert!(
            requests
                .expire(now + Duration::from_millis(1_999))
                .is_empty()
        );
        let (_, outcome) = settled(
            requests
                .expire(now + Duration::from_secs(2))
                .into_iter()
                .next(),
        );
        assert_eq!(
            outcome,
            OperationOutcome::OutcomeUnknown {
                reason: UnknownOutcomeReason::RuntimeUnobservable
            }
        );
    }

    #[test]
    fn the_outcome_window_is_the_one_of_the_transport() {
        // La finestra non è fissa nel modulo: la decide il trasporto. Un
        // budget del resume (limite del PTY più margine) non scade ai 2 s
        // del canale (rilievo M1 della revisione dell'8 dicembre 2026).
        let mut requests = table();
        let raised = announced(&mut requests, &session("s"), S1, 4242);
        let now = Instant::now();
        let resume_budget = Duration::from_secs(12);
        requests.accept(&raised, operation("op-1"), now, resume_budget);
        assert!(requests.expire(now + Duration::from_secs(2)).is_empty());
        assert!(requests.expire(now + Duration::from_secs(11)).is_empty());
        let (_, outcome) = settled(
            requests
                .expire(now + Duration::from_secs(12))
                .into_iter()
                .next(),
        );
        assert_eq!(
            outcome,
            OperationOutcome::OutcomeUnknown {
                reason: UnknownOutcomeReason::RuntimeUnobservable
            }
        );
    }

    #[test]
    fn a_channel_close_ends_the_open_requests_of_its_conversation() {
        let mut requests = table();
        let raised = announced(&mut requests, &session("s"), S1, 4242);
        // Un'altra conversazione non è toccata.
        let other = announced(&mut requests, &session("t"), S2, 9);
        let emissions = requests.note_channel_closed(S1);
        assert_eq!(emissions.len(), 1);
        let (_, closed_request, resolution) = local_close(&emissions[0]);
        assert_eq!(*closed_request, raised);
        assert_eq!(resolution, Applied);
        assert_eq!(
            requests.find(&other),
            Some((session("t"), View::Open)),
            "la richiesta dell'altra conversazione resta aperta"
        );
    }

    #[test]
    fn detach_and_vanished_sessions_close_in_silence() {
        let mut requests = table();
        let session_id = session("s");
        let raised = announced(&mut requests, &session_id, S1, 4242);
        requests.detach_session(&session_id);
        assert_eq!(
            requests.find(&raised),
            Some((session_id.clone(), View::Closed(ClosedReason::Resolved)))
        );

        let vanished = announced(&mut requests, &session_id, S1, 4243);
        requests.drop_session(&session_id);
        assert_eq!(requests.find(&vanished), None);
    }

    #[test]
    fn the_result_that_drops_input_closes_announced_requests_first() {
        let mut requests = table();
        let kept = announced(&mut requests, &session("s"), S1, 4242);
        let dropped = announced(&mut requests, &session("t"), S1, 4243);
        let closes = requests.close_unannounced(&reported(&session("s")));
        assert_eq!(closes.len(), 1);
        assert_eq!(closes[0].request_id, dropped);
        assert_eq!(closes[0].resolution, Applied);
        assert_eq!(requests.find(&kept), Some((session("s"), View::Open)));
    }

    #[test]
    fn held_requests_of_a_reported_session_are_released_in_opening_order() {
        let mut requests = table();
        let session_id = session("s");
        let first = requests
            .open(session_id.clone(), S1, 1, 1, Instant::now(), 7_000)
            .expect("identificatore")
            .expect("richiesta");
        let second = requests
            .open(session_id.clone(), S1, 2, 2, Instant::now(), 7_000)
            .expect("identificatore")
            .expect("richiesta");
        requests.hold(second.clone());
        requests.hold(first.clone());
        assert_eq!(
            requests.release(&reported(&session_id)),
            vec![first, second]
        );
    }
}
