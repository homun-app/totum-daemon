//! Progetti consentiti, schema 1 (N2, AD-059).
//!
//! `projects.json` è l'elenco locale delle cartelle in cui un telefono può
//! avviare un agente. Lo scrive soltanto l'amministrazione locale — a daemon
//! fermo e sotto lock ([`super::Administration::add_project`]), e da N7 anche
//! il thread dell'hub del residente, con le stesse funzioni, mentre il daemon
//! gira —; il residente lo legge all'avvio con [`super::load_projects`] — un
//! documento presente ma inutilizzabile, o di schema futuro, ferma l'avvio — e
//! da N3 l'hub ne è l'unico proprietario, che dal N7 aggiorna senza riavvio.
//!
//! - `projectId` è `prj.` più i primi 8 byte di `SHA-256` dei byte del percorso
//!   canonico, in esadecimali minuscoli: deterministico e indipendente
//!   dall'agente, così una cartella rimossa e riaggiunta riprende lo stesso
//!   identificativo e i grant `project:<id>` restano validi;
//! - `path` è assoluto e canonicalizzato alla registrazione:
//!   [`resolve_directory`] risolve collegamenti, `.` e `..` con il file system
//!   e richiede che la cartella esista; al più 4096 byte e senza NUL;
//! - `label` è facoltativa, al più 256 caratteri senza controlli; senza, vale
//!   il nome dell'ultima cartella;
//! - al più 64 progetti, in ordine di identificativo; il file assente è un
//!   elenco vuoto e `revision` conta le modifiche applicate, quindi non è mai
//!   nulla in un documento che esiste.
//!
//! Il documento è letto con rigore e mai riparato: campi esatti, identificativo
//! coerente col percorso, forme canoniche. Il percorso non sale mai verso il
//! controller: gli eventi e il log portano il solo identificativo, e i
//! dettagli dei rifiuti di lettura non lo nominano.
//!
//! A differenza di `adapters`, `policy` e del registro, l'insieme non è del
//! tutto puro: [`resolve_directory`] è l'unica funzione che tocca il file
//! system, e restituisce una [`Project`] già valida; tutto il resto —
//! [`Projects`], la codifica e l'identificativo — è puro.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::AdminError;

/// Nome del file dei progetti consentiti nella radice di stato.
pub const PROJECTS_FILE: &str = "projects.json";
/// Versione dello schema compresa e scritta da questo incremento.
pub const PROJECTS_SCHEMA_VERSION: u64 = 1;
/// Progetti massimi nell'elenco: lo stesso limite di un `projectList`.
pub const MAX_PROJECTS: usize = totum_contract::limits::MAX_LISTED_PROJECTS;
/// Lunghezza massima in byte di un percorso: quella della `cwd` del contratto.
pub const MAX_PATH_BYTES: usize = totum_contract::limits::MAX_CWD_BYTES;
/// Caratteri massimi di un'etichetta: la regola delle etichette del contratto.
pub const MAX_LABEL_CHARS: usize = totum_contract::limits::MAX_SHORT_TEXT_CHARS;
/// Limite di lettura di `projects.json`. Un documento completo — 64 percorsi
/// di 4096 byte che nel JSON si allungano al più a sei byte ciascuno e 64
/// etichette di 256 caratteri — sta sotto 1,7 MiB; gli altri documenti
/// dell'amministrazione restano entro i 64 KiB di D10.
pub const MAX_PROJECTS_DOCUMENT_BYTES: u64 = 2 * 1024 * 1024;

/// Prefisso dell'identificativo di progetto.
const ID_PREFIX: &str = "prj.";
/// Byte dell'impronta che finiscono nell'identificativo.
const ID_DIGEST_BYTES: usize = 8;

/// Cartella in cui un telefono può avviare una sessione.
///
/// L'identificativo è quello ricavato dal percorso: [`Project::new`] verifica
/// la forma e la coerenza fra i due campi, ed è il costruttore che il modulo
/// usa per ogni voce — in lettura la coerenza è rivalutata a ogni documento.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Project {
    /// `prj.` più 16 esadecimali minuscoli.
    pub project_id: String,
    /// Percorso canonico della cartella, al momento della registrazione.
    pub path: String,
    /// Etichetta scelta localmente; assente, vale il nome della cartella.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl Project {
    /// Verifica identificativo, percorso ed etichetta e restituisce la voce.
    ///
    /// L'identificativo deve essere quello del percorso, il percorso assoluto
    /// e già canonico nella forma — senza `.` e `..`, senza separatori
    /// doppi né uno finale — e l'etichetta, esplicita o ricavata dalla
    /// cartella, deve rispettare la regola del contratto: così un elenco
    /// letto da disco è sempre rappresentabile in un `projectList`.
    pub fn new(
        project_id: String,
        path: String,
        label: Option<String>,
    ) -> Result<Self, AdminError> {
        let project = Self {
            project_id,
            path,
            label,
        };
        project.validate()?;
        Ok(project)
    }

    /// Etichetta da mostrare: quella scelta localmente, altrimenti il nome
    /// dell'ultima cartella del percorso.
    pub fn label(&self) -> &str {
        self.label
            .as_deref()
            .unwrap_or_else(|| folder_name(&self.path))
    }

    fn validate(&self) -> Result<(), AdminError> {
        if !is_project_id(&self.project_id) {
            return Err(invalid(format!(
                "identificativo di progetto fuori dal formato {ID_PREFIX}<16 esadecimali minuscoli>"
            )));
        }
        check_path(&self.path)?;
        if !is_canonical_form(&self.path) {
            return Err(invalid(
                "il percorso di un progetto deve essere assoluto e canonico".to_owned(),
            ));
        }
        if self.project_id != project_id_for(&self.path) {
            return Err(invalid(format!(
                "l'identificativo {} non corrisponde al suo percorso",
                self.project_id
            )));
        }
        match &self.label {
            Some(label) => {
                check_label(label)?;
            }
            None if check_label(self.label()).is_err() => {
                return Err(invalid(
                    "il nome della cartella non è un'etichetta valida: serve `--label`".to_owned(),
                ));
            }
            None => {}
        }
        Ok(())
    }
}

/// Elenco dei progetti consentiti, in ordine di identificativo.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Projects {
    revision: u64,
    entries: Vec<Project>,
}

impl Projects {
    /// Elenco vuoto, prima di qualunque modifica: è ciò che un file assente
    /// significa.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Quante modifiche sono state applicate; zero finché il file non esiste.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Voci in ordine di identificativo.
    pub fn entries(&self) -> &[Project] {
        &self.entries
    }

    /// Voce con quell'identificativo.
    pub fn get(&self, project_id: &str) -> Option<&Project> {
        self.entries
            .iter()
            .find(|project| project.project_id == project_id)
    }

    /// Aggiunge una cartella già risolta con [`resolve_directory`].
    ///
    /// La stessa cartella — stesso percorso canonico — non cambia nulla,
    /// qualunque etichetta sia stata indicata: per cambiarla si toglie la
    /// voce e si riaggiunge. Un identificativo già presente per un altro
    /// percorso è rifiutato: due cartelle non condividono mai un
    /// identificativo, nemmeno per una collisione dell'impronta. La
    /// sessantacinquesima è rifiutata.
    pub fn add(&mut self, project: Project) -> Result<ProjectChange, AdminError> {
        project.validate()?;
        if let Some(existing) = self.get(&project.project_id) {
            if existing.path == project.path {
                return Ok(ProjectChange {
                    project_id: project.project_id,
                    kind: ProjectChangeKind::Added,
                    revision: self.revision,
                    changed: false,
                });
            }
            return Err(invalid(format!(
                "l'identificativo {} è già presente per un altro percorso",
                project.project_id
            )));
        }
        // Invariante: due voci con lo stesso percorso hanno anche lo stesso
        // identificativo, quindi questo ramo non si raggiunge da un documento
        // letto con rigore; lo si tiene perché l'elenco non ammette mai un
        // percorso ripetuto, qualunque sia la sua provenienza.
        if self.entries.iter().any(|entry| entry.path == project.path) {
            return Err(invalid(
                "il percorso del progetto è già presente con un altro identificativo".to_owned(),
            ));
        }
        if self.entries.len() >= MAX_PROJECTS {
            return Err(invalid(format!(
                "progetti oltre {MAX_PROJECTS}: togline uno prima di aggiungerne"
            )));
        }
        let revision = self.next_revision()?;
        let project_id = project.project_id.clone();
        self.entries.push(project);
        self.sort();
        self.revision = revision;
        Ok(ProjectChange {
            project_id,
            kind: ProjectChangeKind::Added,
            revision,
            changed: true,
        })
    }

    /// Toglie una voce; un identificativo assente non è un errore e non
    /// cambia nulla. Uno fuori formato è un rifiuto.
    pub fn remove(&mut self, project_id: &str) -> Result<ProjectChange, AdminError> {
        if !is_project_id(project_id) {
            return Err(invalid(format!(
                "identificativo di progetto {project_id:?} fuori dal formato {ID_PREFIX}<16 esadecimali minuscoli>"
            )));
        }
        let Some(index) = self
            .entries
            .iter()
            .position(|project| project.project_id == project_id)
        else {
            return Ok(ProjectChange {
                project_id: project_id.to_owned(),
                kind: ProjectChangeKind::Removed,
                revision: self.revision,
                changed: false,
            });
        };
        let revision = self.next_revision()?;
        self.entries.remove(index);
        self.revision = revision;
        Ok(ProjectChange {
            project_id: project_id.to_owned(),
            kind: ProjectChangeKind::Removed,
            revision,
            changed: true,
        })
    }

    fn next_revision(&self) -> Result<u64, AdminError> {
        self.revision
            .checked_add(1)
            .ok_or_else(|| invalid("revisione dei progetti al massimo".to_owned()))
    }

    fn sort(&mut self) {
        self.entries
            .sort_by(|left, right| left.project_id.cmp(&right.project_id));
    }
}

/// Ciò che una modifica all'elenco ha fatto.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProjectChangeKind {
    /// La cartella è entrata nell'elenco.
    Added,
    /// La cartella è uscita dall'elenco.
    Removed,
}

impl ProjectChangeKind {
    /// Nome stabile usato nell'evento `projectChanged`.
    pub fn as_str(self) -> &'static str {
        match self {
            ProjectChangeKind::Added => "added",
            ProjectChangeKind::Removed => "removed",
        }
    }
}

/// Esito di una modifica all'elenco.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectChange {
    /// Identificativo del progetto.
    pub project_id: String,
    /// Che cosa è cambiato; anche per una richiesta identica.
    pub kind: ProjectChangeKind,
    /// Revisione del documento dopo la modifica.
    pub revision: u64,
    /// Falso quando la richiesta non ha cambiato nulla.
    pub changed: bool,
}

/// Identificativo di un percorso canonico: `prj.` più i primi 8 byte di
/// `SHA-256` dei byte del percorso, in esadecimali minuscoli. È una funzione
/// pura: due scritture dello stesso percorso hanno lo stesso identificativo
/// su ogni piattaforma, perché conta il testo e non il file system.
pub fn project_id_for(canonical_path: &str) -> String {
    let digest = Sha256::digest(canonical_path.as_bytes());
    format!(
        "{ID_PREFIX}{}",
        crate::controller_registry::hex_lower(&digest[..ID_DIGEST_BYTES])
    )
}

/// Vero per un identificativo nella forma dell'elenco.
pub fn is_project_id(value: &str) -> bool {
    value.strip_prefix(ID_PREFIX).is_some_and(|hex| {
        hex.len() == ID_DIGEST_BYTES * 2
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    })
}

/// Risolve la cartella indicata dall'amministrazione locale in una voce
/// dell'elenco: percorso canonico, identificativo ed etichetta.
///
/// Il percorso dev'essere assoluto, al più [`MAX_PATH_BYTES`] byte e senza
/// NUL; la cartella dev'essere esistente, e i collegamenti, `.` e `..` sono
/// risolti dal file system — su Windows la forma restituita dal sistema è
/// riportata a quella normale, senza il prefisso verbatim. L'etichetta, se
/// indicata, segue la regola del contratto; altrimenti deve poter essere il
/// nome della cartella. Un errore del file system è riportato con il percorso
/// così com'è stato indicato.
pub fn resolve_directory(path: &str, label: Option<&str>) -> Result<Project, AdminError> {
    check_path(path)?;
    let given = Path::new(path);
    if !given.is_absolute() {
        return Err(invalid(
            "il percorso del progetto deve essere assoluto".to_owned(),
        ));
    }
    let label = match label {
        None => None,
        Some(label) => Some(check_label(label)?),
    };
    let canonical = given.canonicalize().map_err(|source| AdminError::Io {
        path: given.to_path_buf(),
        source,
    })?;
    if !canonical.is_dir() {
        return Err(invalid(format!("{path}: non è una cartella")));
    }
    let canonical = strip_verbatim(canonical);
    let canonical = canonical.to_str().ok_or_else(|| {
        invalid("il percorso canonico del progetto non è rappresentabile in UTF-8".to_owned())
    })?;
    check_path(canonical)?;
    Project::new(project_id_for(canonical), canonical.to_owned(), label)
}

/// Su Windows `canonicalize` restituisce il prefisso verbatim (`\\?\`), che
/// un agente ricevuto come directory di lavoro potrebbe non intendere: la
/// forma torna quella normale. Sugli altri sistemi il percorso è già nella
/// forma normale.
fn strip_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(not(windows))]
    {
        path
    }
    #[cfg(windows)]
    {
        match path.to_str().and_then(simplify_verbatim) {
            Some(text) => PathBuf::from(text),
            None => path,
        }
    }
}

/// `\\?\C:\…` diventa `C:\…` e `\\?\UNC\server\share\…` diventa
/// `\\server\share\…`; ogni altra forma è lasciata com'è.
#[cfg(any(windows, test))]
fn simplify_verbatim(text: &str) -> Option<String> {
    let rest = text.strip_prefix(r"\\?\")?;
    match rest.strip_prefix("UNC\\") {
        Some(share) => Some(format!("\\\\{share}")),
        None => Some(rest.to_owned()),
    }
}

fn check_path(path: &str) -> Result<(), AdminError> {
    if path.is_empty() {
        return Err(invalid("percorso del progetto vuoto".to_owned()));
    }
    if path.len() > MAX_PATH_BYTES {
        return Err(invalid(format!(
            "percorso del progetto oltre {MAX_PATH_BYTES} byte"
        )));
    }
    if path.bytes().any(|byte| byte == 0) {
        return Err(invalid("il percorso del progetto contiene NUL".to_owned()));
    }
    Ok(())
}

/// Vero se il percorso è già nella forma che il file system restituisce:
/// radice e componenti, senza `.` e `..`, separatori doppi né uno finale.
///
/// Il confronto è sul testo, non per componenti: `Path` considera uguali
/// `/a//b` e `/a/b`, ma l'identificativo nasce dai byte del percorso.
fn is_canonical_form(path: &str) -> bool {
    let given = Path::new(path);
    if !given.is_absolute() {
        return false;
    }
    let mut rebuilt = PathBuf::new();
    for component in given.components() {
        if matches!(component, Component::CurDir | Component::ParentDir) {
            return false;
        }
        rebuilt.push(component.as_os_str());
    }
    rebuilt.as_os_str() == given.as_os_str()
}

fn check_label(label: &str) -> Result<String, AdminError> {
    let count = label.chars().count();
    if count == 0 || count > MAX_LABEL_CHARS {
        return Err(invalid(format!(
            "etichetta vuota o oltre {MAX_LABEL_CHARS} caratteri"
        )));
    }
    if label.chars().any(char::is_control) {
        return Err(invalid(
            "l'etichetta contiene caratteri di controllo".to_owned(),
        ));
    }
    Ok(label.to_owned())
}

/// Nome dell'ultima cartella del percorso; per una radice, il percorso stesso.
fn folder_name(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path)
}

fn invalid(detail: impl Into<String>) -> AdminError {
    AdminError::Projects {
        detail: detail.into(),
    }
}

#[derive(Deserialize)]
struct SchemaProbe {
    #[serde(rename = "schemaVersion")]
    schema_version: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Document {
    #[serde(rename = "schemaVersion")]
    schema_version: u64,
    revision: u64,
    projects: Vec<Project>,
}

/// Interpreta il documento dei progetti; l'assenza è gestita dal chiamante.
pub(super) fn parse(bytes: &[u8]) -> Result<Projects, AdminError> {
    let probe: SchemaProbe = serde_json::from_slice(bytes).map_err(document_error)?;
    if probe.schema_version != PROJECTS_SCHEMA_VERSION {
        return Err(AdminError::UnsupportedSchema {
            file: PROJECTS_FILE.to_owned(),
            schema_version: probe.schema_version,
        });
    }
    let document: Document = serde_json::from_slice(bytes).map_err(document_error)?;
    if document.schema_version != PROJECTS_SCHEMA_VERSION {
        return Err(invalid("schemaVersion non coerente".to_owned()));
    }
    if document.revision == 0 {
        return Err(invalid(
            "revisione nulla: un documento esiste soltanto dopo una modifica".to_owned(),
        ));
    }
    if document.projects.len() > MAX_PROJECTS {
        return Err(invalid(format!("progetti oltre {MAX_PROJECTS}")));
    }
    let mut projects = Projects {
        revision: document.revision,
        entries: Vec::with_capacity(document.projects.len()),
    };
    for entry in document.projects {
        let project = Project::new(entry.project_id, entry.path, entry.label)?;
        if projects.get(&project.project_id).is_some() {
            return Err(invalid(format!(
                "l'identificativo {} è ripetuto",
                project.project_id
            )));
        }
        if projects
            .entries
            .iter()
            .any(|known| known.path == project.path)
        {
            return Err(invalid(
                "il percorso di un progetto è ripetuto con un altro identificativo".to_owned(),
            ));
        }
        projects.entries.push(project);
    }
    projects.sort();
    Ok(projects)
}

/// Serializza l'elenco in forma canonica, con un solo a capo finale.
pub(super) fn serialize(projects: &Projects) -> Result<Vec<u8>, AdminError> {
    if projects.entries.len() > MAX_PROJECTS {
        return Err(invalid(format!("progetti oltre {MAX_PROJECTS}")));
    }
    let mut sorted = projects.clone();
    sorted.sort();
    for project in &sorted.entries {
        project.validate()?;
    }
    let document = Document {
        schema_version: PROJECTS_SCHEMA_VERSION,
        revision: sorted.revision,
        projects: sorted.entries,
    };
    let mut bytes = serde_json::to_vec(&document).map_err(document_error)?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn document_error(error: serde_json::Error) -> AdminError {
    AdminError::Projects {
        detail: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un percorso di prova della piattaforma: su Unix sotto la radice, su
    /// Windows sotto l'unità `C:`. La forma canonica si valuta con `Path`,
    /// che riconosce come assoluto soltanto ciò che lo è per il file system
    /// corrente — un percorso Unix non passa su Windows e uno di Windows non
    /// passa su Unix —, come i percorsi che `resolve_directory` registra.
    fn sample(parts: &[&str]) -> String {
        let joined = parts.join(std::path::MAIN_SEPARATOR_STR);
        #[cfg(not(windows))]
        {
            format!("/{joined}")
        }
        #[cfg(windows)]
        {
            format!("C:\\{joined}")
        }
    }

    /// La cartella di prova: `totum-daemon` sotto `Users/x`.
    fn canonical() -> String {
        sample(&["Users", "x", "totum-daemon"])
    }

    fn other() -> String {
        sample(&["Users", "x", "altro"])
    }

    /// Il percorso come lo scrive il documento JSON: su Windows ogni
    /// separatore diventa `\\`.
    fn quoted(path: &str) -> String {
        serde_json::Value::String(path.to_owned()).to_string()
    }

    /// Come `sample`, con due separatori fra la prima e la seconda
    /// componente: `Path` li considera uno solo, ma l'identificativo nasce
    /// dal testo.
    fn with_double_separator(parts: &[&str]) -> String {
        let (first, rest) = parts.split_first().expect("una componente");
        let head = sample(std::slice::from_ref(first));
        format!(
            "{head}{sep}{sep}{}",
            rest.join(std::path::MAIN_SEPARATOR_STR),
            sep = std::path::MAIN_SEPARATOR
        )
    }

    /// Come `sample`, con un separatore finale.
    fn with_trailing_separator(parts: &[&str]) -> String {
        format!("{}{}", sample(parts), std::path::MAIN_SEPARATOR)
    }

    fn entry(project_id: &str, path: &str, label: Option<&str>) -> Project {
        Project {
            project_id: project_id.to_owned(),
            path: path.to_owned(),
            label: label.map(str::to_owned),
        }
    }

    #[test]
    fn the_identifier_is_the_first_eight_digest_bytes_of_the_path() {
        let canonical = canonical();
        let digest = Sha256::digest(canonical.as_bytes());
        let mut expected = String::from("prj.");
        for byte in &digest[..8] {
            expected.push_str(&format!("{byte:02x}"));
        }
        assert_eq!(project_id_for(&canonical), expected);
        assert!(is_project_id(&expected));
        assert!(!is_project_id("prj.0123456789ABCDEF"), "maiuscole");
        assert!(!is_project_id("prj.0123456789abcde"), "cifra in meno");
        assert!(!is_project_id("prj.0123456789abcdef0"), "cifra in più");
        assert!(!is_project_id("proj.0123456789abcdef"), "prefisso");
        assert!(!is_project_id(""));
        assert_ne!(project_id_for(&other()), expected);
    }

    #[test]
    fn a_project_is_coherent_and_its_label_defaults_to_the_folder_name() {
        let canonical = canonical();
        let other = other();
        let id = project_id_for(&canonical);
        let project = Project::new(id.clone(), canonical.clone(), None).expect("voce");
        assert_eq!(project.label(), "totum-daemon");
        let labelled =
            Project::new(id.clone(), canonical.clone(), Some("Totum".to_owned())).expect("voce");
        assert_eq!(labelled.label(), "Totum");

        let parts = ["Users", "x", "totum-daemon"];
        let with_parent = sample(&["Users", "x", "..", "x", "totum-daemon"]);
        let doubled = with_double_separator(&parts);
        let trailing = with_trailing_separator(&parts);
        let unpresentable = sample(&["Users", "x", "a\nb"]);
        let root_path = sample(&[]);
        for (what, refused) in [
            (
                "identificativo di un altro percorso",
                entry(&project_id_for(&other), &canonical, None),
            ),
            (
                "identificativo fuori formato",
                entry("prj.X", &canonical, None),
            ),
            (
                "percorso relativo",
                entry(&project_id_for("relativo"), "relativo", None),
            ),
            (
                "percorso con `..`",
                entry(&project_id_for(&with_parent), &with_parent, None),
            ),
            (
                "separatore doppio",
                entry(&project_id_for(&doubled), &doubled, None),
            ),
            (
                "separatore finale",
                entry(&project_id_for(&trailing), &trailing, None),
            ),
            ("percorso vuoto", entry(&project_id_for(""), "", None)),
            ("etichetta vuota", entry(&id, &canonical, Some(""))),
            (
                "etichetta oltre il limite",
                entry(&id, &canonical, Some(&"a".repeat(257))),
            ),
            (
                "etichetta con controlli",
                entry(&id, &canonical, Some("Totum\n")),
            ),
            (
                "cartella il cui nome non è un'etichetta",
                entry(&project_id_for(&unpresentable), &unpresentable, None),
            ),
        ] {
            assert!(
                matches!(
                    Project::new(refused.project_id, refused.path, refused.label),
                    Err(AdminError::Projects { .. })
                ),
                "{what}: accettato"
            );
        }
        // Una cartella dal nome impossibile si registra soltanto con un'etichetta.
        Project::new(
            project_id_for(&unpresentable),
            unpresentable,
            Some("Leggibile".to_owned()),
        )
        .expect("etichetta esplicita");
        // Una radice non ha nome di cartella: l'etichetta è il percorso.
        let root =
            Project::new(project_id_for(&root_path), root_path.clone(), None).expect("radice");
        assert_eq!(root.label(), root_path);
    }

    #[test]
    fn the_same_folder_twice_changes_nothing_and_a_taken_identifier_is_refused() {
        let canonical = canonical();
        let other = other();
        let id = project_id_for(&canonical);
        let project =
            Project::new(id.clone(), canonical.clone(), Some("Totum".to_owned())).expect("voce");
        let mut projects = Projects::empty();
        assert_eq!(projects.revision(), 0);

        let added = projects.add(project.clone()).expect("aggiunta");
        assert!(added.changed);
        assert_eq!(added.kind, ProjectChangeKind::Added);
        assert_eq!(added.revision, 1);
        assert_eq!(added.kind.as_str(), "added");
        assert_eq!(projects.revision(), 1);
        assert_eq!(projects.entries(), [project.clone()].as_slice());

        // La stessa cartella, anche con un'altra etichetta, non cambia nulla.
        let relabelled =
            Project::new(id.clone(), canonical.clone(), Some("Altro".to_owned())).expect("voce");
        let again = projects.add(relabelled).expect("identica");
        assert!(!again.changed);
        assert_eq!(again.revision, 1);
        assert_eq!(projects.get(&id).map(Project::label), Some("Totum"));

        // Una voce con l'identificativo di un'altra cartella — per esempio
        // dopo una collisione dell'impronta — è rifiutata e l'elenco resta
        // com'era.
        projects.entries[0].path = other.clone();
        let before = projects.clone();
        let taken = projects
            .add(project.clone())
            .expect_err("identificativo già presente");
        assert!(
            matches!(&taken, AdminError::Projects { detail } if detail.contains("già presente per un altro percorso")),
            "{taken}"
        );
        assert_eq!(projects, before);
        projects.entries[0].path = canonical.clone();

        // Togliere avanza la revisione; togliere ciò che non c'è non cambia
        // nulla; un identificativo fuori formato è rifiutato.
        let removed = projects.remove(&id).expect("rimozione");
        assert!(removed.changed);
        assert_eq!(removed.kind, ProjectChangeKind::Removed);
        assert_eq!(removed.kind.as_str(), "removed");
        assert_eq!(removed.revision, 2);
        assert!(projects.entries().is_empty());
        let absent = projects.remove(&id).expect("voce assente");
        assert!(!absent.changed);
        assert_eq!(absent.revision, 2);
        assert!(matches!(
            projects.remove("prz"),
            Err(AdminError::Projects { .. })
        ));

        // Rimossa e riaggiunta, la cartella riprende lo stesso identificativo.
        let readded = projects.add(project).expect("riaggiunta");
        assert_eq!(readded.project_id, id);
        assert_eq!(readded.revision, 3);
    }

    #[test]
    fn the_list_is_sorted_by_identifier_and_holds_at_most_the_limit() {
        let mut projects = Projects::empty();
        for index in 0..MAX_PROJECTS {
            let path = sample(&["Users", "x", &format!("p{index:03}")]);
            let project = Project::new(project_id_for(&path), path, None).expect("voce");
            projects.add(project).expect("aggiunta");
        }
        let ids: Vec<String> = projects
            .entries()
            .iter()
            .map(|project| project.project_id.clone())
            .collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        assert_eq!(ids, sorted);
        assert_eq!(projects.revision(), MAX_PROJECTS as u64);

        let overflow = sample(&["Users", "x", "overflow"]);
        let refused = projects
            .add(Project::new(project_id_for(&overflow), overflow.clone(), None).expect("voce"))
            .expect_err("oltre il limite");
        assert!(
            matches!(&refused, AdminError::Projects { detail } if detail.contains("64")),
            "{refused}"
        );
        assert_eq!(projects.entries().len(), MAX_PROJECTS);
        projects.remove(&ids[0]).expect("rimozione");
        projects
            .add(Project::new(project_id_for(&overflow), overflow, None).expect("voce"))
            .expect("c'è di nuovo posto");
        assert_eq!(projects.entries().len(), MAX_PROJECTS);
    }

    #[test]
    fn the_document_round_trips_omits_an_absent_label_and_is_strict() {
        let canonical = canonical();
        let other = other();
        let id = project_id_for(&canonical);
        let mut projects = Projects::empty();
        projects
            .add(Project::new(id.clone(), canonical.clone(), None).expect("voce"))
            .expect("aggiunta");
        projects
            .add(
                Project::new(
                    project_id_for(&other),
                    other.clone(),
                    Some("Altro cartella".to_owned()),
                )
                .expect("voce"),
            )
            .expect("aggiunta");
        let bytes = serialize(&projects).expect("serializzazione");
        let document = String::from_utf8(bytes.clone()).expect("UTF-8");
        // Le voci sono in ordine di identificativo, l'etichetta assente non si
        // scrive e c'è un solo a capo finale.
        let document_entry = |project: &str| {
            format!(
                "{{\"projectId\":\"{}\",\"path\":{}}}",
                project_id_for(project),
                quoted(project)
            )
        };
        let plain = document_entry(&canonical);
        let labelled = format!(
            "{{\"projectId\":\"{}\",\"path\":{},\"label\":\"Altro cartella\"}}",
            project_id_for(&other),
            quoted(&other)
        );
        let (first, second) = if plain < labelled {
            (plain.as_str(), labelled.as_str())
        } else {
            (labelled.as_str(), plain.as_str())
        };
        assert_eq!(
            document,
            format!("{{\"schemaVersion\":1,\"revision\":2,\"projects\":[{first},{second}]}}\n")
        );
        assert_eq!(parse(&bytes).expect("rilettura"), projects);

        let listed = (0..=MAX_PROJECTS)
            .map(|index| document_entry(&sample(&["Users", "x", &format!("p{index:03}")])))
            .collect::<Vec<_>>()
            .join(",");
        for (what, document) in [
            (
                "schema futuro",
                r#"{"schemaVersion":2,"revision":1,"projects":[]}"#.to_owned(),
            ),
            ("non un oggetto", "[]".to_owned()),
            (
                "troncato",
                r#"{"schemaVersion":1,"revision":1,"projects":["#.to_owned(),
            ),
            (
                "campo sconosciuto",
                r#"{"schemaVersion":1,"revision":1,"projects":[],"extra":1}"#.to_owned(),
            ),
            (
                "campo sconosciuto in una voce",
                format!(
                    r#"{{"schemaVersion":1,"revision":1,"projects":[{{"projectId":"{}","path":{},"cwd":{}}}]}}"#,
                    project_id_for(&canonical),
                    quoted(&canonical),
                    quoted(&sample(&["Users", "x"]))
                ),
            ),
            (
                "revisione nulla",
                r#"{"schemaVersion":1,"revision":0,"projects":[]}"#.to_owned(),
            ),
            (
                "oltre il limite",
                format!(r#"{{"schemaVersion":1,"revision":1,"projects":[{listed}]}}"#),
            ),
        ] {
            let refused = parse(document.as_bytes()).expect_err(what);
            if what == "schema futuro" {
                assert!(
                    matches!(refused, AdminError::UnsupportedSchema { ref file, schema_version } if file == PROJECTS_FILE && schema_version == 2),
                    "{what}: {refused}"
                );
            } else {
                assert!(
                    matches!(&refused, AdminError::Projects { .. }),
                    "{what}: {refused}"
                );
            }
        }
        for (what, document) in [
            (
                "identificativo ripetuto per due percorsi",
                format!(
                    r#"{{"schemaVersion":1,"revision":3,"projects":[{},{{"projectId":"{}","path":{}}}]}}"#,
                    document_entry(&canonical),
                    project_id_for(&canonical),
                    quoted(&other)
                ),
            ),
            (
                "identificativo non corrispondente",
                format!(
                    r#"{{"schemaVersion":1,"revision":3,"projects":[{{"projectId":"{}","path":{}}}]}}"#,
                    project_id_for(&other),
                    quoted(&canonical)
                ),
            ),
        ] {
            assert!(parse(document.as_bytes()).is_err(), "{what}");
        }
    }

    #[test]
    fn verbatim_paths_become_normal_paths() {
        assert_eq!(
            simplify_verbatim(r"\\?\C:\Users\x\totum-daemon").as_deref(),
            Some(r"C:\Users\x\totum-daemon")
        );
        assert_eq!(
            simplify_verbatim(r"\\?\UNC\server\share\totum-daemon").as_deref(),
            Some(r"\\server\share\totum-daemon")
        );
        assert_eq!(simplify_verbatim(r"C:\Users\x"), None);
        assert_eq!(simplify_verbatim("/Users/x"), None);
        assert_eq!(simplify_verbatim(r"\\.\C:\Users\x"), None);
    }

    /// Le forme che il file system di Windows restituisce, portate via dal
    /// prefisso verbatim, sono canoniche; quelle che solo `Path` considera
    /// equivalenti, o che non hanno radice, no.
    #[cfg(windows)]
    #[test]
    fn the_forms_returned_by_the_file_system_of_windows_are_canonical() {
        for path in [
            r"C:\",
            r"C:\Users\x\totum-daemon",
            r"\\server\share\totum-daemon",
        ] {
            assert!(is_canonical_form(path), "{path}");
            let project = Project::new(project_id_for(path), path.to_owned(), None)
                .expect("percorso canonico");
            assert_eq!(project.path, path);
        }
        for path in [
            r"C:\Users\x\..\x\totum-daemon",
            r"C:\Users\\x\totum-daemon",
            r"C:\Users\x\totum-daemon\",
            // Il separatore di Unix vale per `Path`, ma non è la forma restituita.
            "C:/Users/x/totum-daemon",
            // Senza disco, o relativi al disco corrente.
            r"\Users\x",
            r"C:Users",
        ] {
            assert!(!is_canonical_form(path), "{path}");
        }
    }
}
