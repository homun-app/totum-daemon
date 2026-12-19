//! La pagina Projects (N6, AD-059): le cartelle da cui un telefono può avviare
//! un agente.
//!
//! `projects.json` è l'elenco locale che la CLI scrive con `totum projects`.
//! Qui le stesse funzioni della libreria lo leggono — [`list`], senza lock e
//! senza creare nulla — e lo cambiano — [`add`] e [`remove`] — in due modi:
//!
//! - con il daemon in esecuzione, da N7 (AD-059), sul canale amministrativo —
//!   `listLocalProjects`, `addProject` e `removeProject` —, serviti dal thread
//!   dell'hub con le stesse funzioni della libreria: la modifica ha effetto
//!   subito, senza riavvio, e i telefoni la vedono dalla stessa connessione;
//! - con il daemon fermo, con lo schema di DA4: la modifica è scritta sotto il
//!   lock esclusivo della radice e vale dal prossimo avvio.
//!
//! L'applicazione non riscrive mai il file e non crea la radice di stato.
//!
//! Aggiungere è un ampliamento — da quella cartella un telefono può avviare un
//! agente — e la libreria pretende la conferma esplicita: qui è già stata data
//! dall'utente nella webview, dopo il foglio che mostra il percorso e l'avviso.
//! Togliere non la richiede. La stessa cartella già in elenco, o un progetto
//! già assente, non cambia nulla.
//!
//! La cartella la sceglie l'utente col selettore di sistema ([`pick_folder`]):
//! il processo ne riceve il percorso e lo risolve con la libreria — canonico,
//! esistente, col nome della cartella come etichetta — e calcola l'avviso
//! ([`survey`], [`outside`]): per ogni adapter in `adapters.json` con un
//! `--observe-root`, una cartella fuori da quella radice è un agente che da lì
//! non potrà essere avviato, perché l'adapter rifiuta una `cwd` fuori dalla
//! propria radice osservata.
//!
//! Il percorso resta nell'applicazione: al telefono arrivano soltanto
//! identificativo ed etichetta, e la pagina lo dice.

use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::{AppHandle, Runtime, WebviewWindow};
use tauri_plugin_dialog::DialogExt;
use totum_daemon::administration::{self, Administration, Confirmation, Project, Projects};
use totum_daemon::journal::Journal;

use super::daemon::{self, DaemonError, DaemonView, Monitor, Presence};

/// Agenti che da una cartella non possono partire, con la radice che osservano.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutsideView {
    /// Il nome della voce in `adapters.json`, che è quello dell'agente.
    pub agent: String,
    /// La radice osservata, com'è scritta nella voce.
    pub root: String,
}

/// Una riga dell'elenco verso la webview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectView {
    pub project_id: String,
    /// L'etichetta che il telefono vede.
    pub label: String,
    /// Il percorso canonico, che resta sul computer dell'utente.
    pub path: String,
    /// Gli agenti collegati che da questa cartella non possono partire.
    pub outside: Vec<OutsideView>,
}

/// L'elenco dei progetti verso la webview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectsView {
    pub projects: Vec<ProjectView>,
    /// Quanti progetti si possono elencare: il limite dell'elenco locale.
    pub limit: usize,
}

impl ProjectsView {
    /// L'elenco vuoto, prima che ci sia una radice che lo conservi.
    pub fn empty() -> Self {
        Self {
            projects: Vec::new(),
            limit: administration::MAX_PROJECTS,
        }
    }
}

/// Una cartella scelta col selettore, risolta con la libreria: è ciò che il
/// foglio di conferma mostra prima di aggiungerla.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PickedView {
    /// Il percorso canonico, come sarà scritto.
    pub path: String,
    /// Il nome della cartella: l'etichetta dell'elenco.
    pub label: String,
    /// La cartella è già in elenco.
    pub listed: bool,
    /// Gli agenti che da questa cartella non possono partire.
    pub outside: Vec<OutsideView>,
}

/// L'elenco dei progetti, letto senza lock e senza creare nulla: una radice
/// assente è un elenco vuoto. Con il daemon in esecuzione l'elenco viene da
/// lui, che lo ha in carico (N7); da fermo, dal file. L'avviso di ogni riga
/// nasce dalle voci di `adapters.json`; un documento degli adapter che non si
/// legge toglie gli avvisi, non l'elenco.
pub fn list() -> Result<ProjectsView, DaemonError> {
    let adapters = observed_adapters();
    let projects = match daemon::list_projects() {
        Ok(view) => rows(
            view.projects.iter().map(|project| {
                (
                    project.project_id.as_str(),
                    project.label.as_str(),
                    project.path.as_str(),
                )
            }),
            &adapters,
        ),
        // Il daemon non risponde: l'elenco è sul file, senza lock.
        Err(DaemonError::Admin(error)) if daemon::channel::absent(&error) => {
            match daemon::offline::open_state_root()? {
                Some(root) => rows(
                    administration::load_projects(&root)
                        .map_err(DaemonError::Projects)?
                        .entries()
                        .iter()
                        .map(|project| {
                            (
                                project.project_id.as_str(),
                                project.label(),
                                project.path.as_str(),
                            )
                        }),
                    &adapters,
                ),
                None => return Ok(ProjectsView::empty()),
            }
        }
        Err(error) => return Err(error),
    };
    Ok(ProjectsView {
        projects,
        limit: administration::MAX_PROJECTS,
    })
}

/// Le righe dell'elenco per i progetti e gli adapter dati: guarda soltanto
/// il file system, per gli avvisi.
pub fn survey(projects: &Projects, adapters: &administration::Adapters) -> Vec<ProjectView> {
    rows(
        projects.entries().iter().map(|project| {
            (
                project.project_id.as_str(),
                project.label(),
                project.path.as_str(),
            )
        }),
        adapters,
    )
}

/// Una riga per progetto — identificativo, etichetta e percorso — con gli
/// avvisi delle radici osservate.
fn rows<'a>(
    projects: impl Iterator<Item = (&'a str, &'a str, &'a str)>,
    adapters: &administration::Adapters,
) -> Vec<ProjectView> {
    projects
        .map(|(project_id, label, path)| ProjectView {
            project_id: project_id.to_owned(),
            label: label.to_owned(),
            path: path.to_owned(),
            outside: outside(path, adapters),
        })
        .collect()
}

/// Una cartella scelta col selettore di sistema, risolta con la libreria e
/// confrontata con l'elenco e con le radici osservate.
pub fn inspect(path: &str) -> Result<PickedView, DaemonError> {
    let projects = match daemon::offline::open_state_root()? {
        Some(root) => administration::load_projects(&root).map_err(DaemonError::Projects)?,
        None => Projects::empty(),
    };
    inspect_with(path, &projects, &observed_adapters()).map_err(DaemonError::Projects)
}

/// Come [`inspect`], per l'elenco e gli adapter dati.
pub fn inspect_with(
    path: &str,
    projects: &Projects,
    adapters: &administration::Adapters,
) -> Result<PickedView, administration::AdminError> {
    let project = administration::resolve_directory(path, None)?;
    // La stessa cartella in elenco porta l'etichetta dell'elenco — quella che
    // il telefono vede —, non il nome della cartella scelto dal selettore.
    let listed = projects
        .get(&project.project_id)
        .filter(|known| known.path == project.path);
    let label = match listed {
        Some(known) => known.label().to_owned(),
        None => project.label().to_owned(),
    };
    Ok(PickedView {
        listed: listed.is_some(),
        outside: outside(&project.path, adapters),
        path: project.path,
        label,
    })
}

/// Aggiunge una cartella ai progetti consentiti come `totum projects add
/// --confirm` (N6). La conferma — che ampliare l'elenco richiede — è già
/// stata data dall'utente nella webview. Il percorso è verificato dalla
/// libreria prima di toccare chiunque; la stessa cartella già in elenco non
/// cambia nulla. Con il daemon in esecuzione la voce è scritta da lui, sul
/// canale amministrativo (N7): ha effetto subito e il daemon non si riavvia.
/// Da fermo è scritta sotto lock, come faceva DA4, e vale dal prossimo avvio.
/// Al ritorno il daemon è com'era prima.
pub fn add(
    monitor: &Monitor,
    path: &str,
    binary: impl FnOnce() -> Result<PathBuf, DaemonError>,
) -> Result<DaemonView, DaemonError> {
    let project = resolve(path)?;
    if is_listed(&project)? {
        return Ok(monitor.current());
    }
    // Da N7, con il daemon in esecuzione la modifica passa da lui.
    if matches!(daemon::presence(), Presence::Running(_)) {
        match daemon::add_project(&project.path, None) {
            Ok(_) => return Ok(monitor.current()),
            // Scomparso fra la presenza e la richiesta: la modifica passa al
            // file, con il daemon fermo.
            Err(DaemonError::Admin(error)) if daemon::channel::absent(&error) => {}
            Err(error) => return Err(error),
        }
    }
    daemon::offline::paused(monitor, binary, || {
        let shared = daemon::offline::lock_root(true)?;
        let mut journal = journal(&shared)?;
        let admin = Administration::open(&shared).map_err(DaemonError::Projects)?;
        let applied = admin
            .add_project(&project.path, None, Confirmation::Confirmed, &mut journal)
            .map_err(DaemonError::Projects)?;
        note_durability(applied.durability);
        Ok(())
    })
    .map(|(_, view)| view)
}

/// Toglie una cartella dai progetti consentiti come `totum projects remove`:
/// non richiede conferma, perché toglie capacità. Un progetto già assente non
/// cambia nulla; un identificativo fuori formato è un rifiuto, prima di
/// toccare chiunque. Con il daemon in esecuzione la voce è tolta da lui, sul
/// canale amministrativo (N7), con effetto subito e senza riavvio; da fermo è
/// scritta sotto lock e vale dal prossimo avvio. Al ritorno il daemon è
/// com'era prima.
pub fn remove(
    monitor: &Monitor,
    project_id: &str,
    binary: impl FnOnce() -> Result<PathBuf, DaemonError>,
) -> Result<DaemonView, DaemonError> {
    if !administration::is_project_id(project_id) {
        return Err(refused(format!(
            "identificativo di progetto {project_id:?} fuori formato prj. + 16 esadecimali minuscoli"
        )));
    }
    if !is_listed_id(project_id)? {
        return Ok(monitor.current());
    }
    // Da N7, con il daemon in esecuzione la modifica passa da lui.
    if matches!(daemon::presence(), Presence::Running(_)) {
        match daemon::remove_project(project_id) {
            Ok(_) => return Ok(monitor.current()),
            Err(DaemonError::Admin(error)) if daemon::channel::absent(&error) => {}
            Err(error) => return Err(error),
        }
    }
    daemon::offline::paused(monitor, binary, || {
        let shared = daemon::offline::lock_root(true)?;
        let mut journal = journal(&shared)?;
        let admin = Administration::open(&shared).map_err(DaemonError::Projects)?;
        let applied = admin
            .remove_project(project_id, &mut journal)
            .map_err(DaemonError::Projects)?;
        note_durability(applied.durability);
        Ok(())
    })
    .map(|(_, view)| view)
}

/// Apre il selettore di cartelle di sistema, con la finestra Connections come
/// padre, e risolve la scelta con [`inspect`]. `None` se l'utente ha chiuso la
/// finestra senza scegliere. L'API bloccante del plugin si chiama da un thread
/// di lavoro, mai da quello dell'interfaccia.
pub fn pick_folder<R: Runtime>(
    app: &AppHandle<R>,
    parent: &WebviewWindow<R>,
) -> Result<Option<PickedView>, DaemonError> {
    let Some(chosen) = app
        .dialog()
        .file()
        .set_parent(parent)
        .blocking_pick_folder()
    else {
        return Ok(None);
    };
    let path: PathBuf = chosen
        .simplified()
        .into_path()
        .map_err(|error| DaemonError::internal(error.to_string()))?;
    let text = path
        .to_str()
        .ok_or_else(|| refused("il percorso della cartella non è rappresentabile in UTF-8"))?
        .to_owned();
    inspect(&text).map(Some)
}

/// Gli agenti che da una cartella non possono partire: uno per ogni adapter
/// con un `--observe-root` che non la contiene, in ordine di nome — quello
/// delle voci. Un adapter senza radice osservata nella sua voce non dice nulla.
pub fn outside(path: &str, adapters: &administration::Adapters) -> Vec<OutsideView> {
    let folder = Path::new(path);
    adapters
        .entries()
        .iter()
        .filter_map(|entry| {
            let root = observe_root(entry)?;
            (!under_root(folder, Path::new(root))).then(|| OutsideView {
                agent: entry.name.clone(),
                root: root.to_owned(),
            })
        })
        .collect()
}

/// La radice osservata di una voce di `adapters.json`: il valore che segue
/// `--observe-root`, com'è scritto.
pub(crate) fn observe_root(entry: &administration::AdapterEntry) -> Option<&str> {
    let flag = entry
        .arguments
        .iter()
        .position(|arg| arg == "--observe-root")?;
    entry.arguments.get(flag + 1).map(String::as_str)
}

/// Vero se la cartella sta sotto la radice osservata, con la regola degli
/// adapter: per componenti — `/tmp/work-evil` non è sotto `/tmp/work` — e,
/// quando il confronto non basta, sulle forme canoniche, perché la cartella
/// dell'elenco è canonica e la radice può passare da un collegamento.
pub(crate) fn under_root(path: &Path, root: &Path) -> bool {
    if !root.is_absolute() || !path.is_absolute() {
        return false;
    }
    if path.starts_with(root) {
        return true;
    }
    match (root.canonicalize(), path.canonicalize()) {
        (Ok(root), Ok(path)) => path.starts_with(&root),
        _ => false,
    }
}

/// Le voci di `adapters.json`, lette senza lock: un documento che non si
/// legge vale come nessuna voce — niente avvisi — e lo dice lo standard error.
fn observed_adapters() -> administration::Adapters {
    match daemon::offline::adapters_config() {
        Ok(adapters) => adapters,
        Err(error) => {
            eprintln!(
                "totum-desktop: adapters.json non letto, nessun avviso sui progetti: {error}"
            );
            administration::Adapters::empty()
        }
    }
}

/// La cartella risolta dalla libreria: assoluta, esistente, canonica.
fn resolve(path: &str) -> Result<Project, DaemonError> {
    administration::resolve_directory(path, None).map_err(DaemonError::Projects)
}

/// La cartella è già in elenco, col suo percorso canonico.
fn is_listed(project: &Project) -> Result<bool, DaemonError> {
    let Some(root) = daemon::offline::open_state_root()? else {
        return Ok(false);
    };
    let projects = administration::load_projects(&root).map_err(DaemonError::Projects)?;
    Ok(projects
        .get(&project.project_id)
        .is_some_and(|known| known.path == project.path))
}

/// Un progetto è in elenco.
fn is_listed_id(project_id: &str) -> Result<bool, DaemonError> {
    let Some(root) = daemon::offline::open_state_root()? else {
        return Ok(false);
    };
    let projects = administration::load_projects(&root).map_err(DaemonError::Projects)?;
    Ok(projects.get(project_id).is_some())
}

/// Il journal sulla radice bloccata, come lo apre la CLI prima di una modifica.
fn journal(shared: &totum_daemon::platform::SharedRoot) -> Result<Journal, DaemonError> {
    Journal::open(shared.clone())
        .map(|(journal, _)| journal)
        .map_err(|error| DaemonError::Projects(administration::AdminError::Journal(error)))
}

fn note_durability(durability: Option<administration::Durability>) {
    if durability == Some(administration::Durability::Unknown) {
        eprintln!(
            "totum-desktop: {}: durabilità della voce di directory non confermata",
            administration::PROJECTS_FILE
        );
    }
}

fn refused(detail: impl Into<String>) -> DaemonError {
    DaemonError::Projects(administration::AdminError::Projects {
        detail: detail.into(),
    })
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    use serde_json::Value;
    use totum_daemon::administration::{self, Adapters, Project, ProjectChangeKind, Projects};

    use super::{
        OutsideView, ProjectsView, inspect_with, observe_root, outside, survey, under_root,
    };

    static NEXT: AtomicU32 = AtomicU32::new(0);

    /// Un computer finto: una casa con `Projects/inside` e una cartella fuori.
    struct Folders {
        scratch: PathBuf,
        home: PathBuf,
        inside: PathBuf,
        away: PathBuf,
    }

    fn folders(label: &str) -> Folders {
        let scratch = std::env::temp_dir().join(format!(
            "totum-projects-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let home = scratch.join("home");
        let inside = home.join("Projects").join("inside");
        let away = scratch.join("away");
        for folder in [&inside, &away] {
            std::fs::create_dir_all(folder).expect("cartella di prova");
        }
        Folders {
            scratch,
            home,
            inside,
            away,
        }
    }

    /// Un programma di adapter di prova, assoluto su ogni sistema: non deve
    /// esistere, l'amministrazione ne verifica soltanto la forma.
    fn program(name: &str) -> String {
        std::env::temp_dir()
            .join("totum-adapters")
            .join(name)
            .display()
            .to_string()
    }

    /// La voce di ZCode, con la radice osservata data o senza.
    fn observing(root: Option<&Path>) -> Adapters {
        let mut adapters = Adapters::empty();
        let arguments = root
            .map(|root| vec!["--observe-root".to_owned(), root.display().to_string()])
            .unwrap_or_default();
        adapters
            .enable(
                "zcode",
                &program("totum-adapter-zcode"),
                arguments.as_slice(),
            )
            .expect("voce di prova");
        adapters
    }

    /// Il percorso canonico nella forma della libreria: su Windows
    /// `canonicalize` restituisce la forma verbatim (`\\?\`), che
    /// `resolve_directory` toglie dall'elenco.
    fn text(path: &Path) -> String {
        let canonical = path.canonicalize().expect("canonica").display().to_string();
        #[cfg(windows)]
        let canonical = canonical
            .strip_prefix(r"\\?\")
            .unwrap_or(&canonical)
            .to_owned();
        canonical
    }

    #[test]
    fn a_folder_outside_the_observed_root_is_an_agent_that_cannot_start() {
        let f = folders("outside");
        let home = f.home.display().to_string();
        let adapters = observing(Some(&f.home));
        // La cartella dell'elenco è canonica; la radice può non esserlo — vedi
        // la prova del collegamento — e la regola ammette entrambi i casi.
        assert!(
            outside(&text(&f.inside), &adapters).is_empty(),
            "dentro la radice"
        );
        assert_eq!(
            outside(&text(&f.away), &adapters),
            [OutsideView {
                agent: "zcode".to_owned(),
                root: home.clone()
            }],
            "fuori dalla radice: l'agente e la radice com'è scritta"
        );
        // Senza `--observe-root` la voce non dice nulla.
        assert!(observe_root(observing(None).get("zcode").expect("voce")).is_none());
        assert!(outside(&text(&f.away), &observing(None)).is_empty());
        // Più adapter: una riga per quello che non contiene la cartella, e
        // quello che la osserva direttamente la ammette.
        let mut two = observing(Some(&f.home));
        two.enable(
            "claude-code",
            &program("totum-adapter-claude-code"),
            &[
                "--claude".to_owned(),
                "/bin/claude".to_owned(),
                "--observe-root".to_owned(),
                f.away.display().to_string(),
            ],
        )
        .expect("seconda voce");
        let away_text = text(&f.away);
        assert_eq!(
            observe_root(two.get("claude-code").expect("voce")),
            Some(f.away.display().to_string().as_str())
        );
        assert_eq!(
            outside(&away_text, &two)
                .iter()
                .map(|entry| entry.agent.as_str())
                .collect::<Vec<_>>(),
            ["zcode"],
            "Claude Code osserva la cartella stessa: da lì può partire"
        );
        assert_eq!(
            outside(&text(&f.inside), &two)
                .iter()
                .map(|entry| entry.agent.as_str())
                .collect::<Vec<_>>(),
            ["claude-code"],
            "ZCode osserva la casa: da dentro può partire, Claude Code no"
        );
        std::fs::remove_dir_all(&f.scratch).ok();
    }

    #[cfg(unix)]
    #[test]
    fn a_root_written_through_a_link_still_admits_its_folders() {
        let f = folders("link");
        let alias = f.scratch.join("house");
        std::os::unix::fs::symlink(&f.home, &alias).expect("collegamento di prova");
        let adapters = observing(Some(&alias));
        let inside_text = text(&f.inside);
        assert!(!Path::new(&inside_text).starts_with(&alias));
        assert!(
            outside(&inside_text, &adapters).is_empty(),
            "la cartella sta sotto la casa, vista anche dal collegamento"
        );
        assert_eq!(outside(&text(&f.away), &adapters).len(), 1);
        std::fs::remove_dir_all(&f.scratch).ok();
    }

    #[test]
    fn under_root_compares_components_and_refuses_relative_roots() {
        // I percorsi assoluti sono di questo sistema: su Windows `/tmp/work`
        // non ha un disco e non è assoluto.
        let base = std::env::temp_dir();
        let work = base.join("totum-under-root-work");
        assert!(under_root(&work, &work));
        assert!(under_root(&work.join("a"), &work));
        // Una cartella che condivide il prefisso come stringa non è dentro.
        let evil = base.join("totum-under-root-work-evil").join("a");
        assert!(!under_root(&evil, &work));
        assert!(!under_root(&base, &work));
        // Un percorso senza radice non è dentro, da nessuna delle due parti.
        assert!(!under_root(Path::new("tmp/work"), &work));
        assert!(!under_root(&work, Path::new("tmp/work")));
        // La radice con un separatore in più è la stessa.
        let slashed = format!("{}/", work.display());
        assert!(under_root(&work, Path::new(&slashed)));
    }

    #[test]
    fn a_picked_folder_is_resolved_with_the_library_and_compared_with_the_list() {
        let f = folders("picked");
        let empty = Projects::empty();
        let adapters = observing(Some(&f.home));
        // Come lo dà il selettore: con `.` — o attraverso un collegamento —
        // la libreria lo rende canonico.
        let given = f.inside.join(".").display().to_string();
        let canonical = text(&f.inside);
        let picked = inspect_with(&given, &empty, &adapters).expect("cartella risolta");
        assert_eq!(picked.path, canonical);
        assert_eq!(picked.label, "inside");
        assert!(!picked.listed);
        assert!(picked.outside.is_empty());
        assert!(administration::is_project_id(
            &administration::project_id_for(&picked.path)
        ));
        // Fuori dalla radice: l'avviso accompagna la scelta.
        let picked = inspect_with(&f.away.display().to_string(), &empty, &adapters)
            .expect("cartella risolta");
        assert_eq!(picked.outside.len(), 1);
        assert!(!picked.listed);
        // Già in elenco, col percorso canonico.
        let mut projects = Projects::empty();
        let change = projects
            .add(
                Project::new(
                    administration::project_id_for(&canonical),
                    canonical.clone(),
                    None,
                )
                .expect("voce"),
            )
            .expect("aggiunta");
        assert!(change.changed);
        assert_eq!(change.kind, ProjectChangeKind::Added);
        let picked = inspect_with(&given, &projects, &adapters).expect("cartella risolta");
        assert!(picked.listed);
        // Ciò che la libreria rifiuta, ciascuno con il suo errore: un percorso
        // relativo e un file sono voci non valide; una cartella che non c'è è
        // un errore del file system, col percorso così com'è stato indicato.
        std::fs::write(f.scratch.join("file"), "x").expect("file di prova");
        let refused = |path: &str| {
            inspect_with(path, &projects, &adapters).expect_err("rifiutato dalla libreria")
        };
        assert!(matches!(
            refused("relativo"),
            administration::AdminError::Projects { .. }
        ));
        let file = f.scratch.join("file");
        assert!(matches!(
            refused(&file.display().to_string()),
            administration::AdminError::Projects { .. }
        ));
        let missing = f.scratch.join("missing");
        assert!(
            matches!(
                refused(&missing.display().to_string()),
                administration::AdminError::Io { ref path, .. } if path == &missing
            ),
            "la cartella che non c'è"
        );
        std::fs::remove_dir_all(&f.scratch).ok();
    }

    #[test]
    fn the_views_are_serialized_in_camel_case() {
        let f = folders("views");
        let away_text = text(&f.away);
        let mut projects = Projects::empty();
        projects
            .add(
                Project::new(
                    administration::project_id_for(&away_text),
                    away_text.clone(),
                    Some("Note e appunti".to_owned()),
                )
                .expect("voce"),
            )
            .expect("aggiunta");
        let view = ProjectsView {
            projects: survey(&projects, &observing(Some(&f.home))),
            limit: administration::MAX_PROJECTS,
        };
        assert_eq!(view.projects.len(), 1);
        assert_eq!(view.projects[0].label, "Note e appunti");
        assert_eq!(view.projects[0].path, away_text);
        assert_eq!(view.projects[0].outside.len(), 1);
        let json: Value = serde_json::to_value(&view).expect("serializzabile");
        assert_eq!(json["limit"], 64);
        assert_eq!(
            json["projects"][0]["projectId"],
            view.projects[0].project_id
        );
        assert_eq!(json["projects"][0]["label"], "Note e appunti");
        assert_eq!(json["projects"][0]["path"], away_text);
        assert_eq!(json["projects"][0]["outside"][0]["agent"], "zcode");
        assert_eq!(
            json["projects"][0]["outside"][0]["root"],
            f.home.display().to_string()
        );
        let picked = inspect_with(&away_text, &projects, &observing(Some(&f.home)))
            .expect("cartella risolta");
        let json: Value = serde_json::to_value(&picked).expect("serializzabile");
        assert_eq!(json["listed"], true);
        assert_eq!(json["label"], "Note e appunti");
        assert_eq!(json["outside"][0]["agent"], "zcode");
        // L'elenco vuoto ha il limite dell'elenco locale.
        let json: Value = serde_json::to_value(ProjectsView::empty()).expect("serializzabile");
        assert_eq!(json, serde_json::json!({ "projects": [], "limit": 64 }));
        std::fs::remove_dir_all(&f.scratch).ok();
    }
}
