//! Client dell'endpoint del controller (M3.2, M3.3; AD-032, AD-033) e
//! presentazione per la CLI.
//!
//! Il client vive nella libreria del daemon e la CLI lo usa senza acquisire
//! una dipendenza dai documenti JSON: qui ci sono la scoperta in sola lettura
//! dell'endpoint, la connessione con la verifica dell'account del server, la
//! conversazione della superficie B, la costruzione dei messaggi e le righe di
//! testo che `totum watch`, `totum decide` e `totum reply` stampano.
//!
//! - [`controller_endpoint`] trova l'endpoint come `status_endpoint`, senza
//!   creare nulla: una radice assente o un endpoint assente sono un errore
//!   «non raggiungibile».
//! - [`Client::connect`] verifica l'account del server prima di inviare
//!   qualunque messaggio — l'UID del peer su macOS e Linux, il SID e il
//!   percorso immagine del processo server su Windows —; un server di un altro
//!   account o non verificabile è rifiutato.
//! - [`Client::open`] invia `streamOpen` con o senza cursore;
//!   [`Client::receive`] attende un messaggio con la pazienza data — senza,
//!   per sempre — e `Silent` lascia la connessione aperta senza consumare
//!   nulla.
//! - [`Projection`] applica i documenti dello snapshot e delle consegne, così
//!   ogni sessione e ogni richiesta compare una volta sola, con l'ultima
//!   revisione. Gli identificatori con cui la si interroga si verificano
//!   prima della rete con [`check_identifiers`].
//!
//! Il trasporto è quello di [`super::transport`]: il client non distingue il
//! socket di dominio Unix dalla named pipe.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use totum_contract::envelope::{ApiSurface, Envelope, MessageType};
use totum_contract::ids::{CommandId, MessageId, RequestId, SessionId};
use totum_contract::message::{Body, ControllerMessage, Message};
use totum_contract::surface_b::{
    CommandBody, CommandLookup, CommandReceipt, CommandState, CommandSubmit, RequestDescriptor,
    RequestKind, RequestState, RequestUpdate, ResyncReason, RiskBasis, RiskClass, SessionView,
    StreamCursor, StreamOpen, StructuredAction,
};
use totum_contract::{ADMIN_SURFACE_VERSION, decode, encode};

use crate::admin::{EXCHANGE_TIMEOUT, Lead};
use crate::administration::{request_kind_name, risk_class_name};

#[cfg(windows)]
use crate::admin::EndpointKind;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use crate::platform;

use super::transport::{Link, connect};
use super::{ControllerError, Exit};

#[cfg(any(target_os = "macos", target_os = "linux"))]
use super::SOCKET_FILE;

/// Contatore dei comandi del processo: l'ultimo numero di `commandId`.
static COMMANDS: AtomicU64 = AtomicU64::new(1);

/// Tempo oltre il quale un client di `watch` considera caduta una connessione
/// muta: tre battiti mancati.
pub const SILENCE_LIMIT: Duration = Duration::from_secs(30);

/// Intervallo fra due tentativi di riconnessione di `watch`.
pub const RECONNECT_INTERVAL: Duration = Duration::from_secs(1);

/// Tempo per cui `watch` tenta di riconnettersi prima di rinunciare.
pub const RECONNECT_LIMIT: Duration = Duration::from_secs(30);

/// Tempo entro cui un comando porta a un esito, con la ricevuta o con le
/// consultazioni.
pub const OUTCOME_LIMIT: Duration = Duration::from_secs(10);

/// Intervallo fra due consultazioni dell'esito di un comando.
pub const LOOKUP_INTERVAL: Duration = Duration::from_millis(200);

/// Pazienza di una risposta che il daemon dà subito: lo snapshot di `watch`
/// e quello con cui `decide` e `reply` cercano la richiesta.
pub const REPLY_PATIENCE: Duration = Duration::from_secs(30);

/// Indirizzo dell'endpoint del controller, ricavato senza scrivere nulla.
///
/// Su macOS e Linux è il percorso di `controller.sock` e richiede che la
/// radice per account esista e rispetti già la politica del daemon: una radice
/// assente produce [`ControllerError::StateAbsent`] e resta assente. Su
/// Windows è il nome della named pipe, derivato dal SID del token del processo
/// senza leggere la radice di stato. Su tutti i sistemi l'endpoint può mancare
/// perché il daemon non è in esecuzione o perché `local-test` non è abilitato,
/// e la scoperta non li distingue.
pub fn controller_endpoint() -> Result<PathBuf, ControllerError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let nominal = platform::state_root()?;
        match platform::open_root_readonly(&nominal)? {
            Some(root) => Ok(root.path().join(SOCKET_FILE)),
            None => Err(ControllerError::StateAbsent { root: nominal }),
        }
    }
    #[cfg(windows)]
    {
        let sid = crate::platform::current_user_sid()?;
        Ok(PathBuf::from(crate::admin::pipe_name(
            EndpointKind::Controller,
            &sid,
        )?))
    }
}

/// Client connesso all'endpoint del controller.
#[derive(Debug)]
pub struct Client {
    link: Link,
    next: u64,
}

impl Client {
    /// Si collega all'endpoint e verifica l'account del server.
    ///
    /// L'account del server viene verificato con le credenziali del peer prima
    /// di inviare qualunque messaggio: un server di un altro account o non
    /// verificabile è rifiutato. Un endpoint assente o non in ascolto è
    /// [`ControllerError::EndpointAbsent`].
    pub fn connect(endpoint: &Path) -> Result<Self, ControllerError> {
        Ok(Self {
            link: connect(endpoint)?,
            next: 0,
        })
    }

    /// Come [`Self::connect`], con il processo server atteso iniettabile
    /// dalle prove: la verifica confronta l'immagine del server con
    /// `expected_daemon` invece che con `totum-daemon.exe` accanto a `totum`.
    #[cfg(all(target_os = "windows", test))]
    pub(crate) fn connect_at(
        endpoint: &Path,
        expected_daemon: &Path,
    ) -> Result<Self, ControllerError> {
        Ok(Self {
            link: super::transport::connect_at(endpoint, expected_daemon)?,
            next: 0,
        })
    }

    /// Invia `streamOpen`: senza cursore chiede uno snapshot nuovo, con il
    /// cursore tenta la ripresa. Il cursore deve avere il formato del contratto.
    pub fn open(&mut self, cursor: Option<&str>) -> Result<(), ControllerError> {
        let cursor = match cursor {
            Some(token) => Some(StreamCursor::new(token)?),
            None => None,
        };
        let id = self.message_id("open")?;
        self.send(&Message {
            envelope: Envelope::new(
                ApiSurface::Controller,
                ADMIN_SURFACE_VERSION,
                id,
                MessageType::StreamOpen,
            ),
            body: Body::Controller(ControllerMessage::StreamOpen(StreamOpen { cursor })),
        })
    }

    /// Invia un messaggio, codificandolo con il contratto.
    pub fn send(&mut self, message: &Message) -> Result<(), ControllerError> {
        let text = encode(message)?;
        self.link
            .write_frame(text.as_bytes(), Instant::now() + EXCHANGE_TIMEOUT)?;
        Ok(())
    }

    /// Attende il messaggio successivo. Con `patience`, nessun byte entro
    /// quel tempo è [`ControllerError::Silent`]: la connessione resta aperta e
    /// nulla è stato consumato. Un frame arrivato deve poi completarsi entro
    /// [`EXCHANGE_TIMEOUT`].
    pub fn receive(&mut self, patience: Option<Duration>) -> Result<Message, ControllerError> {
        let first = match self.link.await_lead(patience)? {
            Lead::Byte(first) => first,
            Lead::Closed => return Err(ControllerError::Closed),
            Lead::Silent => return Err(ControllerError::Silent),
        };
        let deadline = Instant::now() + EXCHANGE_TIMEOUT;
        let length = self.link.read_header(first, deadline)?;
        let document = self.link.read_body(length, deadline)?;
        Ok(decode(&document)?)
    }

    /// Chiude la connessione da entrambi i lati.
    pub fn close(self) {
        self.link.close();
    }

    fn message_id(&mut self, kind: &str) -> Result<MessageId, ControllerError> {
        self.next += 1;
        Ok(MessageId::new(format!(
            "totum.cli.{kind}.{}.{}",
            process::id(),
            self.next
        ))?)
    }
}

/// Identificativo nuovo per un comando, nella forma
/// `cmd-<unix_ms>-<pid>-<n>`.
pub fn new_command_id() -> Result<CommandId, ControllerError> {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    let count = COMMANDS.fetch_add(1, Ordering::Relaxed);
    Ok(CommandId::new(format!(
        "cmd-{millis}-{}-{count}",
        process::id()
    ))?)
}

/// Decisione che il comando porta, legata alla richiesta vista.
#[derive(Clone, Copy, Debug)]
pub enum Decision<'a> {
    /// Approva l'azione.
    Approve,
    /// Rifiuta l'azione, con un motivo facoltativo.
    Reject { reason: Option<&'a str> },
    /// Risponde a una richiesta di input.
    Reply { text: &'a str },
}

/// Comando su una richiesta, con la revisione e l'impronta dell'ultimo
/// `requestUpdate` ricevuto.
pub fn decision(
    command_id: &CommandId,
    session: &str,
    update: &RequestUpdate,
    decision: Decision<'_>,
    confirmed: bool,
) -> Result<CommandSubmit, ControllerError> {
    let request_id = update.request.request_id.clone();
    let request_revision = update.revision;
    let action_digest = update.request.action.digest.clone();
    let command = match decision {
        Decision::Approve => CommandBody::Approve {
            request_id,
            request_revision,
            action_digest,
            confirmed,
        },
        Decision::Reject { reason } => CommandBody::Reject {
            request_id,
            request_revision,
            action_digest,
            confirmed,
            reason: reason.map(str::to_owned),
        },
        Decision::Reply { text } => CommandBody::Reply {
            request_id,
            request_revision,
            action_digest,
            confirmed,
            text: text.to_owned(),
        },
    };
    Ok(CommandSubmit {
        command_id: command_id.clone(),
        session_id: SessionId::new(session)?,
        expires_at_unix_ms: None,
        command,
    })
}

/// Messaggio che invia un comando, con l'identificatore del comando nella
/// forma prevista dal contratto e già validato: un argomento fuori formato è
/// rifiutato qui, prima di toccare la rete.
pub fn submit_message(submit: CommandSubmit) -> Result<Message, ControllerError> {
    let message = Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            MessageId::new(format!("totum.cli.submit.{}", submit.command_id))?,
            MessageType::CommandSubmit,
        ),
        body: Body::Controller(ControllerMessage::CommandSubmit(submit)),
    };
    message.validate()?;
    Ok(message)
}

/// Verifica che il testo di una decisione rispetti il contratto — un motivo
/// breve per `reject`, un testo di risposta per `reply` — senza bisogno di una
/// richiesta: un argomento fuori formato è un uso errato, deciso prima di
/// toccare lo stato o la rete.
pub fn check_decision(choice: Decision<'_>) -> Result<(), ControllerError> {
    let placeholder = RequestUpdate {
        request: RequestDescriptor {
            request_id: RequestId::new("req.placeholder").map_err(ControllerError::from)?,
            session_id: SessionId::new("session.placeholder").map_err(ControllerError::from)?,
            session_revision: 1,
            kind: RequestKind::Approval,
            action: StructuredAction {
                description: "placeholder".to_owned(),
                digest: "0123456789abcdef0123456789abcdef"
                    .parse()
                    .map_err(ControllerError::from)?,
            },
            explanation: None,
            expires_at_unix_ms: None,
            risk: RiskClass::High,
            risk_basis: RiskBasis::Absent,
            reported_risk: None,
        },
        state: RequestState::Pending,
        revision: 1,
    };
    let command = CommandId::new("cmd-placeholder").map_err(ControllerError::from)?;
    let submit = decision(&command, "session.placeholder", &placeholder, choice, true)?;
    submit_message(submit).map(|_| ())
}

/// Verifica che gli identificatori di sessione e di richiesta di un comando
/// abbiano il formato del contratto, senza bisogno dello snapshot, e li
/// restituisce tipizzati. Un identificatore fuori formato è un uso errato,
/// deciso prima di toccare lo stato o la rete: non è una richiesta
/// sconosciuta, che si cerca nello snapshot.
pub fn check_identifiers(
    session: &str,
    request: &str,
) -> Result<(SessionId, RequestId), ControllerError> {
    Ok((SessionId::new(session)?, RequestId::new(request)?))
}

/// Messaggio che consulta un comando.
pub fn lookup_message(command: &CommandId) -> Result<Message, ControllerError> {
    let message = Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            MessageId::new(format!("totum.cli.lookup.{command}"))?,
            MessageType::CommandLookup,
        ),
        body: Body::Controller(ControllerMessage::CommandLookup(CommandLookup {
            command_id: command.clone(),
        })),
    };
    message.validate()?;
    Ok(message)
}

/// Proiezione di quanto ricevuto: ogni sessione e ogni richiesta una volta
/// sola, con l'ultima revisione. I documenti si applicano nell'ordine in cui
/// arrivano — lo snapshot, poi le consegne — e l'ultimo vince.
#[derive(Clone, Debug, Default)]
pub struct Projection {
    sessions: BTreeMap<SessionId, SessionView>,
    requests: BTreeMap<(SessionId, RequestId), RequestUpdate>,
}

impl Projection {
    pub fn new() -> Self {
        Self::default()
    }

    /// Applica un messaggio se porta un documento della superficie B; ogni
    /// altro messaggio si ignora. Vero se ha applicato qualcosa.
    pub fn apply(&mut self, message: &Message) -> bool {
        match &message.body {
            Body::Controller(ControllerMessage::SessionUpdate(update)) => {
                self.sessions
                    .insert(update.session.session_id.clone(), update.session.clone());
                true
            }
            Body::Controller(ControllerMessage::RequestUpdate(update)) => {
                self.requests.insert(
                    (
                        update.request.session_id.clone(),
                        update.request.request_id.clone(),
                    ),
                    update.clone(),
                );
                true
            }
            _ => false,
        }
    }

    /// Ultimo stato noto della richiesta, per identificativi già tipizzati
    /// ([`check_identifiers`]). Il formato non si decide qui: un identificatore
    /// fuori formato rifiutato in questa lookup si confonderebbe con una
    /// richiesta sconosciuta.
    pub fn request(&self, session: &SessionId, request: &RequestId) -> Option<&RequestUpdate> {
        self.requests.get(&(session.clone(), request.clone()))
    }

    /// Sessioni note, in ordine di identificativo.
    pub fn sessions(&self) -> impl Iterator<Item = &SessionView> {
        self.sessions.values()
    }

    /// Richieste in stato `pending`, in ordine di sessione e richiesta.
    pub fn pending(&self) -> impl Iterator<Item = &RequestUpdate> {
        self.requests
            .values()
            .filter(|update| update.state == RequestState::Pending)
    }
}

/// Riga di testo di una sessione, con i valori della rete.
pub fn session_line(session: &SessionView) -> String {
    format!(
        "sessione {} {} {} {} rev={}",
        session.session_id,
        session.state.wire_name(),
        session.product_id,
        session.project_id,
        session.revision
    )
}

/// Riga di testo di una richiesta, con i valori della rete.
pub fn request_line(update: &RequestUpdate) -> String {
    format!(
        "richiesta {} {} {} {} {} rev={} {}",
        update.request.session_id,
        update.request.request_id,
        request_kind_name(update.request.kind),
        risk_class_name(update.request.risk),
        update.state.wire_name(),
        update.revision,
        update.request.action.description
    )
}

/// Riga che annuncia una risincronizzazione, con il nome wire del motivo.
pub fn resync_line(reason: ResyncReason) -> String {
    format!("Risincronizzazione: {}", reason.wire_name())
}

/// Riga di esito di un comando, con il codice dell'eventuale errore.
pub fn receipt_line(receipt: &CommandReceipt) -> String {
    let code = receipt
        .error
        .as_ref()
        .map(|error| format!(" ({})", error.code.wire_name()))
        .unwrap_or_default();
    format!(
        "Comando {}: {}{}",
        receipt.command_id,
        receipt.state.wire_name(),
        code
    )
}

/// Esito della CLI per lo stato di un comando: `None` per uno stato che non è
/// ancora fra quelli definitivi e che va interrogato ancora.
pub fn command_exit(state: CommandState) -> Option<Exit> {
    match state {
        CommandState::Succeeded => Some(Exit::Success),
        CommandState::Rejected | CommandState::Failed | CommandState::Expired => {
            Some(Exit::Refused)
        }
        CommandState::OutcomeUnknown => Some(Exit::Unknown),
        CommandState::Submitted
        | CommandState::Accepted
        | CommandState::Dispatched
        | CommandState::Cancelled => None,
    }
}

/// Il messaggio codificato con `totum_contract::encode`, su una riga.
pub fn encode_line(message: &Message) -> Result<String, ControllerError> {
    Ok(encode(message)?)
}

/// Riga di testo di un documento consegnato dal vivo — la sessione o la
/// richiesta che porta, in qualunque stato —; `None` per un messaggio che non
/// porta un documento.
pub fn document_line(message: &Message) -> Option<String> {
    match &message.body {
        Body::Controller(ControllerMessage::SessionUpdate(update)) => {
            Some(session_line(&update.session))
        }
        Body::Controller(ControllerMessage::RequestUpdate(update)) => Some(request_line(update)),
        _ => None,
    }
}

/// Righe di testo di uno snapshot proiettato: una per sessione, una per
/// richiesta in stato `pending` e il conteggio finale.
pub fn snapshot_lines(projection: &Projection) -> Vec<String> {
    let mut lines: Vec<String> = projection.sessions().map(session_line).collect();
    let pending: Vec<String> = projection.pending().map(request_line).collect();
    let open = pending.len();
    lines.extend(pending);
    lines.push(format!(
        "Snapshot: {} sessioni, {} richieste aperte",
        projection.sessions().count(),
        open
    ));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use totum_contract::surface_b::SessionUpdate;
    use totum_contract::surface_c::{SessionMode, SessionState};

    // Le prove sul trasporto usano un socket di dominio Unix: su Windows lo
    // stesso client è provato sulla named pipe da `controller::windows`.
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    #[cfg(unix)]
    use std::os::unix::net::UnixListener;
    #[cfg(unix)]
    use std::sync::atomic::AtomicU32;
    #[cfg(unix)]
    use std::sync::mpsc;
    #[cfg(unix)]
    use std::thread;
    #[cfg(unix)]
    use totum_contract::decode;
    #[cfg(unix)]
    use totum_contract::ids::CorrelationId;
    #[cfg(unix)]
    use totum_contract::surface_b::StreamSnapshot;

    const DIGEST: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    #[cfg(unix)]
    struct Scratch(PathBuf);

    #[cfg(unix)]
    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "totum-controller-client-{}-{}",
                process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir(&path).expect("directory di prova");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
                .expect("permessi della directory di prova");
            Scratch(path)
        }

        fn socket(&self) -> PathBuf {
            self.0.join("controller.sock")
        }
    }

    #[cfg(unix)]
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn request_update(revision: u64, state: RequestState) -> RequestUpdate {
        RequestUpdate {
            request: RequestDescriptor {
                request_id: RequestId::new("req.approval.one").expect("richiesta"),
                session_id: SessionId::new("totum.session.1").expect("sessione"),
                session_revision: 1,
                kind: RequestKind::Approval,
                action: StructuredAction {
                    description: "Run the synthetic test command".to_owned(),
                    digest: DIGEST.parse().expect("impronta"),
                },
                explanation: None,
                expires_at_unix_ms: None,
                risk: RiskClass::High,
                risk_basis: RiskBasis::Policy,
                reported_risk: Some(RiskClass::Low),
            },
            state,
            revision,
        }
    }

    fn update_message(id: &str, update: &RequestUpdate) -> Message {
        Message {
            envelope: Envelope::new(
                ApiSurface::Controller,
                ADMIN_SURFACE_VERSION,
                MessageId::new(id).expect("identificatore"),
                MessageType::RequestUpdate,
            ),
            body: Body::Controller(ControllerMessage::RequestUpdate(update.clone())),
        }
    }

    fn session_message(id: &str, session: &str, state: SessionState, revision: u64) -> Message {
        Message {
            envelope: Envelope::new(
                ApiSurface::Controller,
                ADMIN_SURFACE_VERSION,
                MessageId::new(id).expect("identificatore"),
                MessageType::SessionUpdate,
            ),
            body: Body::Controller(ControllerMessage::SessionUpdate(SessionUpdate {
                session: SessionView {
                    session_id: SessionId::new(session).expect("sessione"),
                    product_id: "reference".parse().expect("prodotto"),
                    project_id: "proj.one".parse().expect("progetto"),
                    revision,
                    mode: SessionMode::Observed,
                    state,
                    conversation: None,
                    execution: None,
                    capabilities: Vec::new(),
                    unavailable_capabilities: Vec::new(),
                    ended: None,
                },
            })),
        }
    }

    /// Server finto su un socket di prova: legge il primo frame e risponde
    /// come indicato dall'azione.
    #[cfg(unix)]
    enum Reply {
        /// Risponde subito con una parte finale di snapshot.
        Snapshot,
        /// Tace per un po', poi risponde con una parte finale di snapshot.
        Late(Duration),
        /// Chiude la connessione senza rispondere.
        Drop,
    }

    #[cfg(unix)]
    fn serve(scratch: &Scratch, reply: Reply) -> mpsc::Receiver<Message> {
        let listener = UnixListener::bind(scratch.socket()).expect("socket di prova");
        let (sent, seen) = mpsc::channel();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("connessione accettata");
            let request = totum_contract::frame::read_frame(&mut stream).expect("richiesta letta");
            let request = decode(&request).expect("richiesta decodificabile");
            let correlation =
                CorrelationId::new(request.envelope.message_id.as_str()).expect("correlazione");
            let _ = sent.send(request);
            let delay = match reply {
                Reply::Drop => return,
                Reply::Snapshot => Duration::ZERO,
                Reply::Late(delay) => delay,
            };
            thread::sleep(delay);
            let snapshot = Message {
                envelope: Envelope {
                    correlation_id: Some(correlation),
                    ..Envelope::new(
                        ApiSurface::Controller,
                        ADMIN_SURFACE_VERSION,
                        MessageId::new("totum.snapshot.1").expect("identificatore"),
                        MessageType::StreamSnapshot,
                    )
                },
                body: Body::Controller(ControllerMessage::StreamSnapshot(StreamSnapshot {
                    events: Vec::new(),
                    is_final: true,
                    cursor: Some(StreamCursor::new("c0000000000000001").expect("cursore")),
                })),
            };
            let text = encode(&snapshot).expect("snapshot codificabile");
            let _ = totum_contract::frame::write_frame(&mut stream, text.as_bytes());
            thread::sleep(Duration::from_millis(300));
        });
        seen
    }

    #[cfg(unix)]
    #[test]
    fn a_client_opens_a_stream_and_receives_the_correlated_snapshot() {
        let scratch = Scratch::new();
        let seen = serve(&scratch, Reply::Snapshot);
        let mut client = Client::connect(&scratch.socket()).expect("collegato");
        client.open(None).expect("streamOpen inviato");
        let request = seen.recv().expect("richiesta al server");
        assert_eq!(request.message_type(), MessageType::StreamOpen);
        let Body::Controller(ControllerMessage::StreamOpen(open)) = request.body else {
            panic!("atteso uno streamOpen: {request:?}");
        };
        assert!(open.cursor.is_none());
        assert_eq!(
            request.envelope.message_id.as_str(),
            format!("totum.cli.open.{}.1", process::id())
        );

        let message = client
            .receive(Some(Duration::from_secs(2)))
            .expect("snapshot ricevuto");
        assert_eq!(message.message_type(), MessageType::StreamSnapshot);
        client.close();
    }

    #[cfg(unix)]
    #[test]
    fn a_client_opens_with_a_cursor_only_if_the_contract_accepts_it() {
        let scratch = Scratch::new();
        let seen = serve(&scratch, Reply::Snapshot);
        let mut client = Client::connect(&scratch.socket()).expect("collegato");
        // Un cursore fuori formato è un uso errato, deciso prima della rete.
        let refused = client.open(Some("con spazi"));
        assert!(
            matches!(refused, Err(ControllerError::Invalid(_))),
            "{refused:?}"
        );
        client
            .open(Some("c0000000000000042"))
            .expect("streamOpen inviato");
        let request = seen.recv().expect("richiesta al server");
        let Body::Controller(ControllerMessage::StreamOpen(open)) = request.body else {
            panic!("atteso uno streamOpen: {request:?}");
        };
        assert_eq!(
            open.cursor.as_ref().map(StreamCursor::as_str),
            Some("c0000000000000042")
        );
        assert!(
            seen.recv_timeout(Duration::from_millis(100)).is_err(),
            "un solo messaggio è partito"
        );
        client.close();
    }

    #[cfg(unix)]
    #[test]
    fn silence_leaves_the_connection_open_and_consumes_nothing() {
        let scratch = Scratch::new();
        let _seen = serve(&scratch, Reply::Late(Duration::from_millis(400)));
        let mut client = Client::connect(&scratch.socket()).expect("collegato");
        client.open(None).expect("streamOpen inviato");
        let started = Instant::now();
        let silent = client.receive(Some(Duration::from_millis(50)));
        assert!(matches!(silent, Err(ControllerError::Silent)), "{silent:?}");
        assert!(
            started.elapsed() < Duration::from_millis(400),
            "{:?}",
            started.elapsed()
        );
        // La connessione è intatta: la risposta in ritardo arriva.
        let message = client
            .receive(Some(Duration::from_secs(2)))
            .expect("snapshot ricevuto dopo il silenzio");
        assert_eq!(message.message_type(), MessageType::StreamSnapshot);
        client.close();
    }

    #[cfg(unix)]
    #[test]
    fn a_closed_connection_and_an_absent_endpoint_are_distinct_diagnoses() {
        let scratch = Scratch::new();
        let _seen = serve(&scratch, Reply::Drop);
        let mut client = Client::connect(&scratch.socket()).expect("collegato");
        client.open(None).expect("streamOpen inviato");
        let closed = client.receive(Some(Duration::from_secs(2)));
        assert!(matches!(closed, Err(ControllerError::Closed)), "{closed:?}");
        drop(client);

        let absent = Client::connect(&scratch.0.join("assente.sock"));
        assert!(
            matches!(absent, Err(ControllerError::EndpointAbsent { .. })),
            "{absent:?}"
        );
    }

    #[test]
    fn a_command_id_has_the_shape_of_the_specification() {
        let first = new_command_id().expect("identificativo");
        let second = new_command_id().expect("identificativo");
        assert_ne!(first, second);
        let counts: Vec<u64> = [first.to_string(), second.to_string()]
            .iter()
            .map(|text| {
                let mut parts = text.split('-');
                assert_eq!(parts.next(), Some("cmd"), "{text}");
                let millis: u64 = parts.next().expect("unix ms").parse().expect("numerico");
                assert!(millis > 1_700_000_000_000, "{text}");
                assert_eq!(
                    parts.next(),
                    Some(process::id().to_string().as_str()),
                    "il processo: {text}"
                );
                let count: u64 = parts.next().expect("contatore").parse().expect("numerico");
                assert_eq!(parts.next(), None, "{text}");
                count
            })
            .collect();
        assert!(
            counts[0] < counts[1],
            "il contatore cresce: {} poi {}",
            counts[0],
            counts[1]
        );
    }

    #[test]
    fn a_command_is_bound_to_the_request_seen_and_validated_before_the_network() {
        let command = CommandId::new("cmd-1-2-3").expect("comando");
        let update = request_update(7, RequestState::Pending);
        let submit = decision(
            &command,
            "totum.session.1",
            &update,
            Decision::Approve,
            true,
        )
        .expect("comando");
        assert_eq!(submit.command_id, command);
        assert_eq!(submit.session_id.as_str(), "totum.session.1");
        assert!(submit.expires_at_unix_ms.is_none());
        match &submit.command {
            CommandBody::Approve {
                request_id,
                request_revision,
                action_digest,
                confirmed,
            } => {
                assert_eq!(request_id.as_str(), "req.approval.one");
                assert_eq!(
                    *request_revision, 7,
                    "la revisione dell'ultimo requestUpdate"
                );
                assert_eq!(action_digest.as_str(), DIGEST);
                assert!(*confirmed);
            }
            other => panic!("attesa un'approvazione: {other:?}"),
        }
        let message = submit_message(submit).expect("messaggio valido");
        assert_eq!(message.message_type(), MessageType::CommandSubmit);
        assert_eq!(
            message.envelope.message_id.as_str(),
            "totum.cli.submit.cmd-1-2-3"
        );
        encode(&message).expect("codificabile");

        // Argomenti fuori formato: rifiutati qui, senza toccare la rete.
        let reason = "x".repeat(257);
        let too_long = decision(
            &command,
            "totum.session.1",
            &update,
            Decision::Reject {
                reason: Some(reason.as_str()),
            },
            true,
        )
        .expect("comando");
        assert!(matches!(
            submit_message(too_long),
            Err(ControllerError::InvalidMessage(_))
        ));
        let empty = decision(
            &command,
            "totum.session.1",
            &update,
            Decision::Reply { text: "" },
            true,
        )
        .expect("comando");
        assert!(matches!(
            submit_message(empty),
            Err(ControllerError::InvalidMessage(_))
        ));
        let control = decision(
            &command,
            "totum.session.1",
            &update,
            Decision::Reply { text: "riga\u{7}" },
            false,
        )
        .expect("comando");
        assert!(matches!(
            submit_message(control),
            Err(ControllerError::InvalidMessage(_))
        ));
        let no_reason = decision(
            &command,
            "totum.session.1",
            &update,
            Decision::Reject { reason: None },
            false,
        )
        .and_then(submit_message)
        .expect("un rifiuto senza motivo è valido");
        assert_eq!(no_reason.message_type(), MessageType::CommandSubmit);

        // Una sessione fuori formato è un uso errato.
        assert!(matches!(
            decision(&command, "con spazio", &update, Decision::Approve, true),
            Err(ControllerError::Invalid(_))
        ));

        let lookup = lookup_message(&command).expect("consultazione");
        assert_eq!(lookup.message_type(), MessageType::CommandLookup);
        assert_eq!(lookup.envelope.correlation_id, None);
        encode(&lookup).expect("codificabile");
    }

    #[test]
    fn identifiers_are_typed_before_the_state_and_the_network() {
        let (session, request) = check_identifiers("totum.session.1", "req.approval.one")
            .expect("identificatori nel formato del contratto");
        assert_eq!(session.as_str(), "totum.session.1");
        assert_eq!(request.as_str(), "req.approval.one");
        let longest = "s".repeat(128);
        check_identifiers(&longest, &longest).expect("il limite di 128 byte è ammesso");

        // Fuori formato è un uso errato, con l'uscita 2: non dipende dalla
        // rete e non si presenta come una richiesta sconosciuta.
        let too_long = "s".repeat(129);
        for (session, request, field) in [
            ("sess one", "req.one", "SessionId"),
            ("sess.one", "req one", "RequestId"),
            ("", "req.one", "SessionId"),
            ("sess.one", "", "RequestId"),
            ("sess/one", "req.one", "SessionId"),
            ("sess.one", "req@one", "RequestId"),
            (too_long.as_str(), "req.one", "SessionId"),
            ("sess.one", too_long.as_str(), "RequestId"),
        ] {
            let refused =
                check_identifiers(session, request).expect_err("identificatore fuori formato");
            assert!(
                matches!(&refused, ControllerError::Invalid(error) if error.field == field),
                "{refused:?}"
            );
            assert_eq!(refused.exit(), Exit::Usage, "{refused}");
        }
    }

    #[test]
    fn a_projection_keeps_one_entry_per_session_and_request_with_the_last_revision() {
        let mut projection = Projection::new();
        assert!(
            !projection.apply(&Message {
                envelope: Envelope::new(
                    ApiSurface::Controller,
                    ADMIN_SURFACE_VERSION,
                    MessageId::new("beat").expect("identificatore"),
                    MessageType::Heartbeat,
                ),
                body: Body::Controller(ControllerMessage::Heartbeat(
                    totum_contract::surface_b::Heartbeat {
                        cursor: None,
                        up_to_date: true,
                    },
                )),
            }),
            "un battito non è un documento da proiettare"
        );

        for (index, (session, state, revision)) in [
            ("totum.session.2", SessionState::Working, 0),
            ("totum.session.1", SessionState::Approval, 0),
            ("totum.session.1", SessionState::Approval, 1),
            ("totum.session.2", SessionState::Input, 1),
        ]
        .into_iter()
        .enumerate()
        {
            assert!(projection.apply(&session_message(
                &format!("s.{index}"),
                session,
                state,
                revision
            )));
        }
        let lines: Vec<String> = projection.sessions().map(session_line).collect();
        assert_eq!(
            lines,
            vec![
                "sessione totum.session.1 approval reference proj.one rev=1",
                "sessione totum.session.2 input reference proj.one rev=1",
            ],
            "una riga per sessione, in ordine di identificativo, con l'ultima revisione"
        );

        let applied = request_update(2, RequestState::Applied);
        assert!(projection.apply(&update_message(
            "r.0",
            &request_update(1, RequestState::Pending)
        )));
        assert!(projection.apply(&update_message("r.1", &applied)));
        assert_eq!(projection.pending().count(), 0, "l'ultimo stato vince");
        let session = SessionId::new("totum.session.1").expect("sessione");
        let request = RequestId::new("req.approval.one").expect("richiesta");
        assert_eq!(projection.request(&session, &request), Some(&applied));
        assert!(
            projection
                .request(&session, &RequestId::new("req.other").expect("richiesta"))
                .is_none()
        );
        assert!(
            projection
                .request(
                    &SessionId::new("totum.session.9").expect("sessione"),
                    &request
                )
                .is_none()
        );

        let mut live = Projection::new();
        live.apply(&update_message(
            "r.0",
            &request_update(1, RequestState::Pending),
        ));
        let pending: Vec<String> = live.pending().map(request_line).collect();
        assert_eq!(
            pending,
            vec![
                "richiesta totum.session.1 req.approval.one approval high pending rev=1 Run the synthetic test command"
            ]
        );
    }

    #[test]
    fn outcomes_map_to_the_exit_codes_of_the_specification() {
        for (state, expected) in [
            (CommandState::Succeeded, Some(Exit::Success)),
            (CommandState::Rejected, Some(Exit::Refused)),
            (CommandState::Failed, Some(Exit::Refused)),
            (CommandState::Expired, Some(Exit::Refused)),
            (CommandState::OutcomeUnknown, Some(Exit::Unknown)),
            (CommandState::Submitted, None),
            (CommandState::Accepted, None),
            (CommandState::Dispatched, None),
            (CommandState::Cancelled, None),
        ] {
            assert_eq!(command_exit(state), expected, "{state:?}");
        }

        let command = CommandId::new("cmd-1-2-3").expect("comando");
        assert_eq!(
            receipt_line(&CommandReceipt {
                command_id: command.clone(),
                state: CommandState::Succeeded,
                outcome: None,
                error: None,
                session_id: None,
            }),
            "Comando cmd-1-2-3: succeeded"
        );
        assert_eq!(
            receipt_line(&CommandReceipt {
                command_id: command,
                state: CommandState::Rejected,
                outcome: None,
                error: Some(totum_contract::ProtocolError::new(
                    totum_contract::ErrorCode::PermissionDenied,
                    false
                )),
                session_id: None,
            }),
            "Comando cmd-1-2-3: rejected (permissionDenied)"
        );
        assert_eq!(
            resync_line(ResyncReason::InvalidCursor),
            "Risincronizzazione: invalidCursor"
        );
    }
}
