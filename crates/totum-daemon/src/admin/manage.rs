//! Amministrazione dei controller con il daemon acceso (D14, AD-050).
//!
//! Fino a D13 le modifiche al registro richiedevano la radice libera: con il
//! daemon in esecuzione `totum controllers revoke` era rifiutato, e un'app
//! desktop sempre accesa non avrebbe potuto revocare un telefono. Questo
//! modulo porta sul canale amministrativo:
//!
//! - `listControllers`, servito dal thread della connessione con una lettura
//!   del registro che non occupa lo slot dell'amministrazione, come fa il
//!   canale del controller ([`crate::channel::surface`]);
//! - `revokeController`, che il thread della connessione affida al thread
//!   dell'hub, unico proprietario del journal (AD-029): lì l'amministrazione
//!   scrive il registro e pubblica `controllerChanged`, sotto il lock di
//!   processo che serializza le scritture del registro
//!   ([`crate::administration::exclusive`]).
//!
//! Le connessioni del canale TLS rileggono il registro ogni
//! [`REGISTRY_RECHECK`](crate::channel::surface::REGISTRY_RECHECK): un
//! controller revocato riceve il solo `appError revoked` e la connessione si
//! chiude, e una nuova connessione è rifiutata alla prima consegna.
//!
//! L'elenco non porta mai la chiave pubblica intera né la credenziale del
//! relay: soltanto l'impronta `SHA-256[..8]` della chiave, la stessa che la
//! conferma del pairing mostra. Da N2 (AD-059) ogni voce porta le azioni
//! concesse del controller, soltanto quando non sono vuote.
//!
//! Da N7 (AD-059) lo stesso collegamento e lo stesso thread dell'hub servono
//! l'elenco dei progetti consentiti, che sta in [`super::projects`]: [`Job`]
//! porta anche le sue due modifiche, e [`forward`] è l'attesa comune.
//!
//! Da AD-071 servono anche i permessi e il nome di un telefono:
//! `setControllerGrants` è affidato al thread dell'hub e scritto con la stessa
//! amministrazione di `totum controllers grants` a daemon fermo — l'ampliamento
//! esige la conferma esplicita che arriva nel documento — e l'hub applica i
//! grant nuovi senza riavvio, dopo averli verificati e **prima** di scrivere;
//! se dopo la scrittura non li applica, il telefono è dimenticato e scollegato.
//! `renameController` rinomina con la stessa amministrazione di `totum
//! controllers rename`. È il percorso con cui l'applicazione concede i
//! permessi di un telefono già associato e ne cambia il nome da Connections.

use std::fmt;
use std::sync::mpsc;
use std::time::Duration;

use serde::Serialize;
use sha2::{Digest, Sha256};
use totum_contract::surface_a::{
    ChannelSummary, ControllerErrorCode, ControllerList, ControllerView, ControllerViewState,
};
use totum_contract::{AdminMessage, limits};

use crate::administration::{self, AdminError, Administration, Confirmation, load_registry};
use crate::controller_registry::{
    self, Change, Controller, ControllerGrants, ControllerState, RegistryError, hex_lower,
};
use crate::diagnostics::events::EventLog;
use crate::hub::{Hub, HubError};
use crate::journal::Journal;
use crate::platform::SharedRoot;
use totum_contract::GrantSet;

use super::projects::{ProjectRefusal, ProjectWork};

/// Attesa massima della risposta del thread dell'hub a una revoca, a un
/// cambio dei grant e a una rinomina: resta entro lo scambio di
/// [`EXCHANGE_TIMEOUT`](super::EXCHANGE_TIMEOUT), così il client riceve un
/// `controllerError` `timeout` invece di una chiusura muta.
pub const REVOKE_WAIT: Duration = Duration::from_secs(3);

/// Lavoro affidato al thread dell'hub.
pub(crate) enum Job {
    Revoke {
        controller_id: String,
        reply: mpsc::SyncSender<Result<Revoked, Refusal>>,
    },
    /// Aggiunta di una cartella ai progetti consentiti (N7).
    AddProject {
        path: String,
        label: Option<String>,
        confirmed: bool,
        reply: mpsc::SyncSender<Result<ProjectWork, ProjectRefusal>>,
    },
    /// Rimozione di una cartella dall'elenco (N7).
    RemoveProject {
        project_id: String,
        reply: mpsc::SyncSender<Result<ProjectWork, ProjectRefusal>>,
    },
    /// Cambio dei grant di un telefono (AD-071). L'esito verso il cliente e
    /// il fatto che il controller sia stato dimenticato dall'hub viaggiano
    /// insieme: [`GrantsOutcome`].
    SetGrants {
        controller_id: String,
        grants: ControllerGrants,
        confirmed: bool,
        reply: mpsc::SyncSender<Result<GrantsApplied, Refusal>>,
    },
    /// Nuovo nome di un telefono (AD-071).
    Rename {
        controller_id: String,
        name: String,
        reply: mpsc::SyncSender<Result<Renamed, Refusal>>,
    },
}

/// Perché un lavoro non ha avuto risposta dal thread dell'hub.
pub(crate) enum Silence {
    /// Il thread non c'è più: la coda dei lavori non ha nessuno che la serve.
    Gone,
    /// Il thread è terminato dopo che il lavoro era in coda.
    Lost,
    /// Nessuna risposta entro l'attesa: l'esito non è noto.
    Timeout,
}

/// Affida un lavoro al thread dell'hub e ne attende l'esito entro `wait`.
///
/// Senza risposta entro l'attesa l'esito non è noto — il lavoro potrebbe
/// essere servito più tardi — e `silence` lo traduce nel rifiuto tipizzato
/// della famiglia del lavoro.
pub(crate) fn forward<T, R>(
    link: &Link,
    job: Job,
    reply: mpsc::Receiver<Result<T, R>>,
    wait: Duration,
    silence: impl FnOnce(Silence) -> R,
) -> Result<T, R> {
    if link.jobs.send(job).is_err() {
        return Err(silence(Silence::Gone));
    }
    match reply.recv_timeout(wait) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(silence(Silence::Timeout)),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(silence(Silence::Lost)),
    }
}

/// Esito di una revoca applicata o già in vigore.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Revoked {
    pub changed: bool,
    pub grant_revision: u64,
}

/// Rifiuto tipizzato, con un dettaglio breve senza contenuti.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Refusal {
    pub code: ControllerErrorCode,
    pub detail: String,
}

impl Refusal {
    fn new(code: ControllerErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }
}

/// Collegamento del processo residente: radice condivisa per le letture,
/// coda dei lavori verso il thread dell'hub e stato del canale.
#[derive(Clone)]
pub(crate) struct Link {
    pub shared: SharedRoot,
    pub jobs: mpsc::Sender<Job>,
    pub channel: ChannelSummary,
}

impl fmt::Debug for Link {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Link")
            .field("channel", &self.channel)
            .finish_non_exhaustive()
    }
}

/// Elenco dei controller del registro, letto senza occupare lo slot
/// dell'amministrazione.
///
/// Le voci sono in ordine di identificativo, come nel registro. Se l'elenco
/// completo non entra nel limite del messaggio, le voci in coda sono omesse e
/// `truncated` lo dichiara: nessuna voce è mai riportata a metà.
pub(crate) fn list(shared: &SharedRoot) -> Result<ControllerList, Refusal> {
    let registry = load_registry(shared.verified_root()).map_err(internal)?;
    let mut list = ControllerList {
        grant_revision: registry.grant_revision(),
        controllers: Vec::new(),
        truncated: false,
    };
    for controller in registry.controllers() {
        if list.controllers.len() >= limits::MAX_LISTED_CONTROLLERS {
            list.truncated = true;
            break;
        }
        list.controllers.push(view(controller));
    }
    while encoded_len(&list) > BODY_BUDGET {
        if list.controllers.pop().is_none() {
            break;
        }
        list.truncated = true;
    }
    Ok(list)
}

/// Spazio per il corpo di un elenco verso il canale: il limite del messaggio
/// meno un margine per l'envelope, che porta identificativi e correlazione
/// della richiesta. Vale anche per l'elenco dei progetti
/// ([`super::projects::list_projects`]).
pub(super) const BODY_BUDGET: usize = limits::MAX_MESSAGE_BYTES - 1024;

/// Quanto occupa un documento del contratto una volta codificato; il massimo
/// rappresentabile se non si codifica.
pub(super) fn encoded_len<T: Serialize>(document: &T) -> usize {
    serde_json::to_vec(document).map_or(usize::MAX, |bytes| bytes.len())
}

fn view(controller: &Controller) -> ControllerView {
    let destinations: Vec<String> = controller
        .grants
        .destinations
        .iter()
        .take(limits::MAX_LISTED_DESTINATIONS)
        .map(controller_registry::destination_to_str)
        .collect();
    ControllerView {
        controller_id: controller.id.clone(),
        name: controller.name.clone(),
        state: match controller.state {
            ControllerState::Active => ControllerViewState::Active,
            ControllerState::Pending => ControllerViewState::Pending,
            ControllerState::Revoked => ControllerViewState::Revoked,
        },
        revision: controller.revision,
        max_class: controller.grants.max_class,
        destinations,
        destination_count: u64::try_from(controller.grants.destinations.len()).unwrap_or(u64::MAX),
        kinds: controller.grants.kinds.iter().copied().collect(),
        actions: controller.grants.actions.iter().copied().collect(),
        fingerprint: controller.public_key.as_deref().and_then(fingerprint),
        first_contact_ms: controller.first_contact.filter(|&value| value > 0),
        pending_expires_at_ms: controller.pending_expires_at_ms.filter(|&value| value > 0),
    }
}

/// I grant del documento sul filo (AD-071) in quelli del registro: le
/// destinazioni hanno la forma dell'elenco, che il contratto ha già validato.
pub(crate) fn grants_from_wire(request: &GrantSet) -> ControllerGrants {
    let mut destinations = std::collections::BTreeSet::new();
    for destination in &request.destinations {
        if let Ok(destination) = controller_registry::destination_from_str(destination) {
            destinations.insert(destination);
        }
    }
    ControllerGrants {
        max_class: request.max_class,
        destinations,
        kinds: request.kinds.iter().copied().collect(),
        actions: request.actions.iter().copied().collect(),
    }
}

/// Impronta `SHA-256[..8]` della chiave pubblica compressa, come nella
/// conferma del pairing. Una chiave non esadecimale non ha impronta.
fn fingerprint(public_key: &str) -> Option<String> {
    let bytes = decode_hex(public_key)?;
    Some(hex_lower(&Sha256::digest(&bytes)[..8]))
}

fn decode_hex(value: &str) -> Option<Vec<u8>> {
    if !value.len().is_multiple_of(2) {
        return None;
    }
    (0..value.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(value.get(index..index + 2)?, 16).ok())
        .collect()
}

/// Affida la revoca al thread dell'hub e ne attende l'esito entro
/// [`REVOKE_WAIT`].
///
/// Senza risposta entro l'attesa l'esito non è noto: la revoca potrebbe
/// essere applicata più tardi, e il rifiuto `timeout` lo dichiara.
pub(crate) fn request_revoke(link: &Link, controller_id: &str) -> Result<Revoked, Refusal> {
    let (reply, outcome) = mpsc::sync_channel(1);
    let job = Job::Revoke {
        controller_id: controller_id.to_owned(),
        reply,
    };
    forward(link, job, outcome, REVOKE_WAIT, |silence| match silence {
        Silence::Gone => Refusal::new(
            ControllerErrorCode::Unavailable,
            "il thread dell'hub non è in esecuzione",
        ),
        Silence::Lost => Refusal::new(
            ControllerErrorCode::Unavailable,
            "il thread dell'hub è terminato prima di rispondere",
        ),
        Silence::Timeout => Refusal::new(
            ControllerErrorCode::Timeout,
            "l'hub non ha risposto: esito non noto, verifica con l'elenco dei controller",
        ),
    })
}

/// Esito di un cambio di grant (AD-071).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct GrantsApplied {
    pub changed: bool,
    pub grant_revision: u64,
}

/// L'esito del cambio dei grant sul thread dell'hub (AD-071): l'esito verso
/// il cliente e, quando l'hub non ha potuto applicare ciò che il registro ha
/// già accettato, il fatto che il controller sia stato dimenticato — e la
/// sua connessione va chiusa.
#[derive(Debug)]
pub(crate) struct GrantsOutcome {
    pub result: Result<GrantsApplied, Refusal>,
    pub forgotten: bool,
}

/// Esito di una rinomina (AD-071).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Renamed {
    pub changed: bool,
    pub grant_revision: u64,
}

/// Affida il cambio dei grant al thread dell'hub e ne attende l'esito entro
/// [`REVOKE_WAIT`], con le stesse conseguenze della revoca quando non risponde.
pub(crate) fn request_set_grants(
    link: &Link,
    controller_id: &str,
    grants: &ControllerGrants,
    confirmed: bool,
) -> Result<GrantsApplied, Refusal> {
    let (reply, outcome) = mpsc::sync_channel(1);
    let job = Job::SetGrants {
        controller_id: controller_id.to_owned(),
        grants: grants.clone(),
        confirmed,
        reply,
    };
    forward(link, job, outcome, REVOKE_WAIT, |silence| match silence {
        Silence::Gone => Refusal::new(
            ControllerErrorCode::Unavailable,
            "il thread dell'hub non è in esecuzione",
        ),
        Silence::Lost => Refusal::new(
            ControllerErrorCode::Unavailable,
            "il thread dell'hub è terminato prima di rispondere",
        ),
        Silence::Timeout => Refusal::new(
            ControllerErrorCode::Timeout,
            "l'hub non ha risposto: esito non noto, verifica con l'elenco dei controller",
        ),
    })
}

/// Esegue il cambio dei grant sul thread dell'hub (AD-071), con la stessa
/// amministrazione di `totum controllers grants` a daemon fermo: è l'intero
/// insieme dei grant a essere riscritto. Un ampliamento senza la conferma
/// esplicita è rifiutato e nulla è scritto; una riduzione non la chiede.
/// Il controller di prova locale ha grant fissi.
///
/// **Fallisce chiuso.** L'hub verifica i grant *prima* della scrittura —
/// destinazioni di sessione che il catalogo non ha, hub bloccato — e un
/// rifiuto lascia il registro intatto; poi il registro è scritto e l'hub
/// applica i grant nuovi. Se l'applicazione fallisce lo stesso, l'hub
/// dimentica il controller — nessun grant in memoria, i suoi stream chiusi —
/// e l'esito è un rifiuto `internal`, mai un successo: il telefono resta
/// scollegato finché non si ricollega e rilegge il registro. La traccia
/// `admin.changed` (D16) va al log del processo.
pub(crate) fn serve_set_grants(
    shared: &SharedRoot,
    hub: &mut Hub,
    controller_id: &str,
    grants: &ControllerGrants,
    confirmed: bool,
    log: Option<&EventLog>,
) -> GrantsOutcome {
    let outcome = |result| GrantsOutcome {
        result,
        forgotten: false,
    };
    if controller_registry::is_local_test(controller_id) {
        return outcome(Err(Refusal::new(
            ControllerErrorCode::Unsupported,
            "il controller di prova locale ha grant fissi",
        )));
    }
    // 1. L'hub verifica prima che il registro cambi.
    if let Err(error) = hub.check_controller_grants(grants) {
        return outcome(Err(match error {
            HubError::UnknownDestination => Refusal::new(
                ControllerErrorCode::Internal,
                "una destinazione di sessione non è nel catalogo: nulla è stato cambiato",
            ),
            _ => Refusal::new(
                ControllerErrorCode::Unavailable,
                "l'hub non può applicare i grant: nulla è stato cambiato",
            ),
        }));
    }
    let confirmation = if confirmed {
        Confirmation::Confirmed
    } else {
        Confirmation::Missing
    };
    // 2. Il registro, con la stessa amministrazione della CLI.
    let _exclusive = administration::exclusive();
    let administration = match Administration::open(shared) {
        Ok(administration) => match log {
            Some(log) => administration.with_log(log.clone()),
            None => administration,
        },
        Err(error) => return outcome(Err(internal(error))),
    };
    let applied = match administration.set_grants(
        controller_id,
        grants.clone(),
        confirmation,
        hub.journal_mut(),
    ) {
        Ok(applied) => applied,
        Err(AdminError::Registry(RegistryError::Unknown { .. })) => {
            return outcome(Err(Refusal::new(
                ControllerErrorCode::UnknownController,
                "nessun controller con questo identificativo",
            )));
        }
        Err(AdminError::Registry(RegistryError::Revoked { .. })) => {
            return outcome(Err(Refusal::new(
                ControllerErrorCode::Unsupported,
                "il telefono è revocato",
            )));
        }
        Err(AdminError::ConfirmationRequired { .. }) => {
            return outcome(Err(Refusal::new(
                ControllerErrorCode::ConfirmationRequired,
                "ampliare i permessi richiede la conferma esplicita",
            )));
        }
        // Come la revoca: una scrittura il cui evento non è pubblicato si
        // rilegge dal registro.
        Err(AdminError::Stream(_)) => match administration.registry() {
            Ok(registry) => match registry.get(controller_id) {
                Some(controller) if controller.grants == *grants => {
                    administration::RegistryApplied {
                        change: Change {
                            controller: controller_id.to_owned(),
                            kind: controller_registry::ChangeKind::GrantsChanged,
                            grant_revision: registry.grant_revision(),
                            changed: true,
                        },
                        replaced: None,
                        durability: None,
                        event_seq: None,
                    }
                }
                _ => {
                    return outcome(Err(Refusal::new(
                        ControllerErrorCode::Internal,
                        "cambio dei permessi non confermato dal registro",
                    )));
                }
            },
            Err(error) => return outcome(Err(internal(error))),
        },
        Err(error) => return outcome(Err(internal(error))),
    };
    if !applied.change.changed {
        return outcome(Ok(GrantsApplied {
            changed: false,
            grant_revision: applied.change.grant_revision,
        }));
    }
    // 3. L'hub applica i grant nuovi; se non riesce, il telefono resta fuori.
    if let Err(_error) = hub.sync_controller(controller_id, grants.clone()) {
        hub.forget_controller(controller_id);
        return GrantsOutcome {
            result: Err(Refusal::new(
                ControllerErrorCode::Internal,
                "i permessi sono scritti ma l'hub non li ha applicati: il telefono è scollegato",
            )),
            forgotten: true,
        };
    }
    GrantsOutcome {
        result: Ok(GrantsApplied {
            changed: true,
            grant_revision: applied.change.grant_revision,
        }),
        forgotten: false,
    }
}

/// Affida la rinomina al thread dell'hub e ne attende l'esito.
pub(crate) fn request_rename(
    link: &Link,
    controller_id: &str,
    name: &str,
) -> Result<Renamed, Refusal> {
    let (reply, outcome) = mpsc::sync_channel(1);
    let job = Job::Rename {
        controller_id: controller_id.to_owned(),
        name: name.to_owned(),
        reply,
    };
    forward(link, job, outcome, REVOKE_WAIT, |silence| match silence {
        Silence::Gone => Refusal::new(
            ControllerErrorCode::Unavailable,
            "il thread dell'hub non è in esecuzione",
        ),
        Silence::Lost => Refusal::new(
            ControllerErrorCode::Unavailable,
            "il thread dell'hub è terminato prima di rispondere",
        ),
        Silence::Timeout => Refusal::new(
            ControllerErrorCode::Timeout,
            "l'hub non ha risposto: esito non noto, verifica con l'elenco dei controller",
        ),
    })
}

/// Esegue la rinomina sul thread dell'hub (AD-071) con l'amministrazione di
/// `totum controllers rename`: `controllerChanged` `renamed` nel journal e la
/// traccia nel log del processo. Il controller di prova locale ha un nome
/// fisso.
pub(crate) fn serve_rename(
    shared: &SharedRoot,
    controller_id: &str,
    name: &str,
    journal: &mut Journal,
    log: Option<&EventLog>,
) -> Result<Renamed, Refusal> {
    if controller_registry::is_local_test(controller_id) {
        return Err(Refusal::new(
            ControllerErrorCode::Unsupported,
            "il controller di prova locale ha un nome fisso",
        ));
    }
    let _exclusive = administration::exclusive();
    let administration = Administration::open(shared).map_err(internal)?;
    let administration = match log {
        Some(log) => administration.with_log(log.clone()),
        None => administration,
    };
    match administration.rename(controller_id, name, journal) {
        Ok(applied) => Ok(Renamed {
            changed: applied.change.changed,
            grant_revision: applied.change.grant_revision,
        }),
        Err(AdminError::Registry(RegistryError::Unknown { .. })) => Err(Refusal::new(
            ControllerErrorCode::UnknownController,
            "nessun controller con questo identificativo",
        )),
        Err(AdminError::Stream(_)) => {
            let registry = administration.registry().map_err(internal)?;
            match registry.get(controller_id) {
                Some(controller) if controller.name == name => Ok(Renamed {
                    changed: true,
                    grant_revision: registry.grant_revision(),
                }),
                _ => Err(Refusal::new(
                    ControllerErrorCode::Internal,
                    "rinomina non confermata dal registro",
                )),
            }
        }
        Err(error) => Err(internal(error)),
    }
}

/// Esegue la revoca sul thread dell'hub.
///
/// Il controller di prova locale non si amministra da qui: il suo endpoint è
/// deciso all'avvio e si disattiva con il daemon fermo. Una pubblicazione
/// dell'evento fallita dopo il commit non annulla la revoca: il registro è
/// riletto e, se la voce risulta revocata, l'esito è la revoca applicata.
pub(crate) fn serve_revoke(
    shared: &SharedRoot,
    controller_id: &str,
    journal: &mut Journal,
) -> Result<Revoked, Refusal> {
    if controller_registry::is_local_test(controller_id) {
        return Err(Refusal::new(
            ControllerErrorCode::Unsupported,
            "il controller di prova locale si disattiva con il daemon fermo",
        ));
    }
    let _exclusive = administration::exclusive();
    let administration = Administration::open(shared).map_err(internal)?;
    match administration.revoke(controller_id, journal) {
        Ok(applied) => Ok(Revoked {
            changed: applied.change.changed,
            grant_revision: applied.change.grant_revision,
        }),
        Err(AdminError::Registry(RegistryError::Unknown { .. })) => Err(Refusal::new(
            ControllerErrorCode::UnknownController,
            "nessun controller con questo identificativo",
        )),
        Err(AdminError::Stream(_)) => {
            let registry = administration.registry().map_err(internal)?;
            match registry.get(controller_id) {
                Some(controller) if controller.state == ControllerState::Revoked => Ok(Revoked {
                    changed: true,
                    grant_revision: registry.grant_revision(),
                }),
                _ => Err(Refusal::new(
                    ControllerErrorCode::Internal,
                    "revoca non confermata dal registro",
                )),
            }
        }
        Err(error) => Err(internal(error)),
    }
}

fn internal(error: AdminError) -> Refusal {
    // Il dettaglio dell'amministrazione può nominare percorsi della radice:
    // al client arriva soltanto la categoria.
    let detail = match error {
        AdminError::Registry(_) => "registro dei controller non interpretabile",
        AdminError::AlreadyOpen { .. } => "amministrazione occupata",
        AdminError::Journal(_) => "journal non scrivibile",
        _ => "lettura o scrittura del registro fallita",
    };
    Refusal::new(ControllerErrorCode::Internal, detail)
}

/// Risposta tipizzata a un rifiuto.
pub(crate) fn refusal_message(refusal: Refusal) -> AdminMessage {
    AdminMessage::ControllerError(totum_contract::surface_a::ControllerError {
        code: refusal.code,
        detail: refusal.detail,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::streaming::Destination;
    use totum_contract::surface_b::{ControllerAction, RiskClass};

    #[test]
    fn the_fingerprint_is_the_first_eight_bytes_of_the_key_digest() {
        let key = format!("02{}", "11".repeat(32));
        let expected = hex_lower(&Sha256::digest(decode_hex(&key).expect("hex"))[..8]);
        assert_eq!(fingerprint(&key).as_deref(), Some(expected.as_str()));
        assert_eq!(expected.len(), 16);
        assert_eq!(fingerprint("0g"), None);
        assert_eq!(fingerprint("012"), None);
    }

    #[test]
    fn the_view_carries_the_granted_actions_and_nothing_else_of_the_grants() {
        let mut controller = Controller::new("ctrl-1", "Telefono").expect("voce");
        let plain = view(&controller);
        assert!(plain.actions.is_empty(), "nessuna azione concessa");
        controller.grants.max_class = RiskClass::High;
        controller.grants.destinations.insert(Destination::project(
            "prj.5e1d9c4b7a3028f6".parse().expect("progetto"),
        ));
        controller
            .grants
            .actions
            .insert(ControllerAction::StartSession);
        let granted = view(&controller);
        assert_eq!(granted.actions, [ControllerAction::StartSession]);
        assert_eq!(granted.max_class, RiskClass::High);
        assert_eq!(granted.destinations, ["project:prj.5e1d9c4b7a3028f6"]);
        assert_eq!(granted.destination_count, 1);
        assert!(granted.kinds.is_empty());
        assert!(granted.fingerprint.is_none());
    }
}
