//! Progetti consentiti con il daemon acceso (N7, AD-059).
//!
//! Fino a N6 l'elenco locale delle cartelle in cui un telefono può avviare un
//! agente si scriveva soltanto a daemon fermo — dalla CLI e dall'applicazione
//! desktop, che per cambiarlo fermava e riavviava il daemon, interrompendo le
//! sessioni avviate dal telefono. Questo modulo porta sul canale amministrativo
//! le stesse tre richieste di `totum projects`, come D14 fece per i controller:
//!
//! - `listLocalProjects`, servito dal thread della connessione con una
//!   lettura dell'elenco che non occupa lo slot dell'amministrazione: porta i
//!   percorsi, perché resta sul canale dell'account — al telefono va il
//!   `projectList` della superficie B, senza;
//! - `addProject` e `removeProject`, che il thread della connessione affida al
//!   thread dell'hub, unico proprietario del journal e dell'elenco (AD-029):
//!   lì le stesse funzioni della libreria di `totum projects` —
//!   [`Administration::add_project`] e [`remove_project`] — scrivono
//!   `projects.json`, pubblicano `projectChanged` e lasciano `admin.changed`
//!   nel log del processo, sotto il lock di processo che serializza le
//!   scritture ([`crate::administration::exclusive`]); poi l'hub prende in
//!   carico l'elenco com'è rimasto scritto, senza riavvio.
//!
//! Aggiungere è un ampliamento e la conferma esplicita che la libreria
//! pretenderebbe viaggia nella richiesta: senza, nulla è scritto. I rifiuti
//! della cartella — non assoluta, che non c'è, fuori forma — sono risposte
//! `invalidPayload` col testo della libreria, che può nominare il percorso
//! così come il client lo ha mandato; gli altri sono categorie, mai un
//! percorso della radice.
//!
//! [`remove_project`]: crate::administration::Administration::remove_project

use std::sync::mpsc;
use std::time::Duration;

use totum_contract::AdminMessage;
use totum_contract::limits;
use totum_contract::surface_a::{LocalProject, LocalProjectList, ProjectErrorCode};

use crate::administration::{
    self, AdminError, Administration, Confirmation, ProjectChange, ProjectChangeKind, Projects,
    resolve_directory,
};
use crate::diagnostics::events::EventLog;
use crate::journal::Journal;
use crate::platform::SharedRoot;

use super::manage::{BODY_BUDGET, Job, Link, Silence, encoded_len, forward};

/// Attesa massima della risposta del thread dell'hub a una modifica
/// dell'elenco: resta entro lo scambio di
/// [`EXCHANGE_TIMEOUT`](super::EXCHANGE_TIMEOUT), così il client riceve un
/// `projectError` `timeout` invece di una chiusura muta. È più larga di
/// quella della revoca, perché la modifica scrive due file — l'elenco e il
/// journal — e il thread dell'hub può essere occupato da un adapter.
pub const PROJECTS_WAIT: Duration = Duration::from_secs(4);

/// Quanto del testo della libreria arriva in un `projectError`: il dettaglio
/// del contratto è di al più 512 caratteri, e il percorso rifiutato può
/// essere lungo.
const DETAIL_CHARS: usize = 300;

/// La modifica applicata e l'elenco com'è rimasto scritto: ciò che il thread
/// dell'hub restituisce a una `addProject` o `removeProject`.
pub(crate) type ProjectWork = (ProjectChange, Projects);

/// Rifiuto tipizzato di una richiesta sui progetti, con un dettaglio breve.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ProjectRefusal {
    pub code: ProjectErrorCode,
    pub detail: String,
}

impl ProjectRefusal {
    fn new(code: ProjectErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }
}

/// Elenco locale dei progetti consentiti, letto senza occupare lo slot
/// dell'amministrazione.
///
/// Le voci sono in ordine di identificativo, come nell'elenco. Se l'elenco
/// completo non entra nel limite del messaggio, le voci in coda sono omesse e
/// `truncated` lo dichiara: nessuna voce è mai riportata a metà.
pub(crate) fn list_projects(shared: &SharedRoot) -> Result<LocalProjectList, ProjectRefusal> {
    let projects = administration::load_projects(shared.verified_root()).map_err(internal)?;
    let mut list = LocalProjectList {
        revision: projects.revision(),
        projects: Vec::new(),
        truncated: false,
    };
    for project in projects.entries() {
        if list.projects.len() >= limits::MAX_LISTED_PROJECTS {
            list.truncated = true;
            break;
        }
        list.projects.push(LocalProject {
            project_id: project.project_id.clone(),
            label: project.label().to_owned(),
            path: project.path.clone(),
        });
    }
    while encoded_len(&list) > BODY_BUDGET {
        if list.projects.pop().is_none() {
            break;
        }
        list.truncated = true;
    }
    Ok(list)
}

/// Affida un'aggiunta al thread dell'hub e ne attende l'esito entro
/// [`PROJECTS_WAIT`]. Senza risposta entro l'attesa l'esito non è noto: la
/// modifica potrebbe essere applicata più tardi, e il rifiuto `timeout` lo
/// dichiara.
pub(crate) fn request_add_project(
    link: &Link,
    path: &str,
    label: Option<&str>,
    confirmed: bool,
) -> Result<ProjectChange, ProjectRefusal> {
    request_add_project_within(link, path, label, confirmed, PROJECTS_WAIT)
}

/// Come [`request_add_project`], per una rimozione.
pub(crate) fn request_remove_project(
    link: &Link,
    project_id: &str,
) -> Result<ProjectChange, ProjectRefusal> {
    request_remove_project_within(link, project_id, PROJECTS_WAIT)
}

/// [`request_add_project`] con l'attesa scelta: le prove la accorciano.
pub(crate) fn request_add_project_within(
    link: &Link,
    path: &str,
    label: Option<&str>,
    confirmed: bool,
    wait: Duration,
) -> Result<ProjectChange, ProjectRefusal> {
    let (reply, outcome) = mpsc::sync_channel(1);
    let job = Job::AddProject {
        path: path.to_owned(),
        label: label.map(str::to_owned),
        confirmed,
        reply,
    };
    forward(link, job, outcome, wait, silent).map(|(change, _)| change)
}

/// [`request_remove_project`] con l'attesa scelta: le prove la accorciano.
pub(crate) fn request_remove_project_within(
    link: &Link,
    project_id: &str,
    wait: Duration,
) -> Result<ProjectChange, ProjectRefusal> {
    let (reply, outcome) = mpsc::sync_channel(1);
    let job = Job::RemoveProject {
        project_id: project_id.to_owned(),
        reply,
    };
    forward(link, job, outcome, wait, silent).map(|(change, _)| change)
}

fn silent(silence: Silence) -> ProjectRefusal {
    match silence {
        Silence::Gone | Silence::Lost => ProjectRefusal::new(
            ProjectErrorCode::Unavailable,
            "il thread dell'hub non è in esecuzione",
        ),
        Silence::Timeout => ProjectRefusal::new(
            ProjectErrorCode::Timeout,
            "l'hub non ha risposto: esito non noto, verifica con l'elenco dei progetti",
        ),
    }
}

/// Esegue l'aggiunta sul thread dell'hub: le stesse funzioni di `totum
/// projects add`, con la conferma che viaggia nella richiesta.
///
/// La cartella è risolta dalla libreria prima di toccare lo stato: un
/// percorso o un'etichetta rifiutati sono `invalidPayload` col testo della
/// libreria e non aprono l'amministrazione. Poi, sotto il lock di processo,
/// l'amministrazione scrive l'elenco, pubblica `projectChanged` e lascia la
/// traccia nel log del processo — quando c'è, perché la radice non si può
/// aprire una seconda volta. Una pubblicazione fallita dopo il commit non
/// annulla la modifica: l'elenco è riletto e, se vi risulta, l'esito è la
/// modifica applicata.
pub(crate) fn serve_add_project(
    shared: &SharedRoot,
    journal: &mut Journal,
    log: Option<&EventLog>,
    path: &str,
    label: Option<&str>,
    confirmed: bool,
) -> Result<ProjectWork, ProjectRefusal> {
    // Il percorso, così come il client lo ha mandato, può comparire nel
    // rifiuto: è suo, e non è un percorso della radice.
    let project = resolve_directory(path, label).map_err(input)?;
    let confirmation = if confirmed {
        Confirmation::Confirmed
    } else {
        Confirmation::Missing
    };
    let _exclusive = administration::exclusive();
    let administration = open(shared, log)?;
    match administration.add_project(&project.path, label, confirmation, journal) {
        Ok(applied) => Ok((applied.change, applied.projects)),
        Err(error) => settled(
            &administration,
            ProjectChangeKind::Added,
            &project.project_id,
            error,
        ),
    }
}

/// Esegue la rimozione sul thread dell'hub: come `totum projects remove`,
/// senza conferma. Un identificativo fuori formato è `invalidPayload`; uno
/// assente non è un errore e non cambia nulla.
pub(crate) fn serve_remove_project(
    shared: &SharedRoot,
    journal: &mut Journal,
    log: Option<&EventLog>,
    project_id: &str,
) -> Result<ProjectWork, ProjectRefusal> {
    let _exclusive = administration::exclusive();
    let administration = open(shared, log)?;
    match administration.remove_project(project_id, journal) {
        Ok(applied) => Ok((applied.change, applied.projects)),
        Err(error) => settled(
            &administration,
            ProjectChangeKind::Removed,
            project_id,
            error,
        ),
    }
}

/// L'esito di una modifica rifiutata dall'amministrazione. La pubblicazione
/// dell'evento fallita dopo il commit non annulla la modifica, che è già
/// scritta: l'elenco è riletto e, se la modifica vi risulta, è l'esito.
fn settled(
    administration: &Administration,
    kind: ProjectChangeKind,
    project_id: &str,
    error: AdminError,
) -> Result<ProjectWork, ProjectRefusal> {
    if !matches!(error, AdminError::Stream(_)) {
        return Err(state(error));
    }
    let projects = administration.projects().map_err(internal)?;
    let applied = match kind {
        ProjectChangeKind::Added => projects.get(project_id).is_some(),
        ProjectChangeKind::Removed => projects.get(project_id).is_none(),
    };
    if !applied {
        return Err(ProjectRefusal::new(
            ProjectErrorCode::Internal,
            "modifica non confermata dall'elenco",
        ));
    }
    Ok((
        ProjectChange {
            project_id: project_id.to_owned(),
            kind,
            revision: projects.revision(),
            changed: true,
        },
        projects,
    ))
}

/// L'amministrazione sulla radice, con il log del processo quando c'è: nel
/// residente la traccia della modifica va al thread del log (N7).
fn open(shared: &SharedRoot, log: Option<&EventLog>) -> Result<Administration, ProjectRefusal> {
    let administration = Administration::open(shared).map_err(internal)?;
    Ok(match log {
        Some(log) => administration.with_log(log.clone()),
        None => administration,
    })
}

/// Un rifiuto della cartella o dell'etichetta, prima di toccare lo stato: il
/// testo è quello della libreria e può nominare il percorso indicato.
fn input(error: AdminError) -> ProjectRefusal {
    match error {
        AdminError::Projects { detail } => {
            ProjectRefusal::new(ProjectErrorCode::InvalidPayload, brief(detail))
        }
        AdminError::Io { path, source } => ProjectRefusal::new(
            ProjectErrorCode::InvalidPayload,
            brief(format!("{}: {source}", path.display())),
        ),
        other => state(other),
    }
}

/// Un rifiuto dell'amministrazione dopo che la cartella era risolta: ciò che
/// la libreria dice dell'elenco — l'elenco pieno, un identificativo che non
/// torna — è `invalidPayload` col suo testo, che non nomina percorsi; la
/// conferma mancante ha il suo codice; il resto è una categoria, mai un
/// percorso della radice.
fn state(error: AdminError) -> ProjectRefusal {
    match error {
        AdminError::ConfirmationRequired { .. } => ProjectRefusal::new(
            ProjectErrorCode::ConfirmationRequired,
            "aggiungere un progetto richiede la conferma esplicita",
        ),
        AdminError::Projects { detail } => {
            ProjectRefusal::new(ProjectErrorCode::InvalidPayload, brief(detail))
        }
        other => internal(other),
    }
}

fn internal(error: AdminError) -> ProjectRefusal {
    // Il dettaglio dell'amministrazione può nominare percorsi della radice:
    // al client arriva soltanto la categoria.
    let detail = match error {
        AdminError::Registry(_) => "registro dei controller non interpretabile",
        AdminError::AlreadyOpen { .. } => "amministrazione occupata",
        AdminError::Journal(_) | AdminError::Stream(_) => "journal non scrivibile",
        _ => "lettura o scrittura dell'elenco fallita",
    };
    ProjectRefusal::new(ProjectErrorCode::Internal, detail)
}

/// Il testo della libreria in una riga che sta in un `projectError`: senza
/// caratteri di controllo e entro il dettaglio del contratto.
fn brief(detail: String) -> String {
    let brief: String = detail
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    if brief.is_empty() {
        "richiesta rifiutata".to_owned()
    } else {
        brief.chars().take(DETAIL_CHARS).collect()
    }
}

/// Risposta tipizzata a un rifiuto.
pub(crate) fn refusal_message(refusal: ProjectRefusal) -> AdminMessage {
    AdminMessage::ProjectError(totum_contract::surface_a::ProjectError {
        code: refusal.code,
        detail: refusal.detail,
    })
}

/// Rifiuto di un processo che non amministra i progetti.
pub(crate) fn unmanaged() -> ProjectRefusal {
    ProjectRefusal::new(
        ProjectErrorCode::Unavailable,
        "il processo non amministra i progetti",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_detail_of_a_refusal_is_one_line_within_the_contract_limit() {
        let long = "é".repeat(1000);
        let brief = super::brief(long);
        assert_eq!(brief.chars().count(), DETAIL_CHARS);
        assert!(
            brief.chars().count() <= totum_contract::limits::MAX_DETAIL_CHARS,
            "sta nel dettaglio del contratto"
        );
        let lines = super::brief("prima riga\nseconda\r\ttab".to_owned());
        assert_eq!(lines, "prima rigasecondatab");
        assert_eq!(super::brief("\u{7f}\n".to_owned()), "richiesta rifiutata");
    }

    #[test]
    fn the_refusals_keep_the_codes_of_the_contract() {
        let error = AdminError::ConfirmationRequired { operation: "x" };
        assert_eq!(state(error).code, ProjectErrorCode::ConfirmationRequired);
        let error = AdminError::Projects {
            detail: "progetti oltre 64: togline uno prima di aggiungerne".to_owned(),
        };
        let refusal = state(error);
        assert_eq!(refusal.code, ProjectErrorCode::InvalidPayload);
        assert_eq!(
            refusal.detail,
            "progetti oltre 64: togline uno prima di aggiungerne"
        );
        // Il percorso indicato dal client può comparire in un rifiuto della
        // cartella; un errore interno dà soltanto la categoria.
        let error = AdminError::Io {
            path: std::path::PathBuf::from("/client/given"),
            source: std::io::Error::other("No such file or directory"),
        };
        let refusal = input(error);
        assert_eq!(refusal.code, ProjectErrorCode::InvalidPayload);
        assert!(
            refusal.detail.contains("/client/given"),
            "{}",
            refusal.detail
        );
        let error = AdminError::Io {
            path: std::path::PathBuf::from("/root/.admin.1.tmp"),
            source: std::io::Error::other("disk full"),
        };
        let refusal = internal(error);
        assert_eq!(refusal.code, ProjectErrorCode::Internal);
        assert_eq!(refusal.detail, "lettura o scrittura dell'elenco fallita");
    }
}
