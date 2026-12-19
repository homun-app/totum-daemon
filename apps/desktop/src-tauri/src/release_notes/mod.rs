//! Le note di rilascio (DA7c): un file per lingua, `en.json` e `it.json`, in
//! `resources/release-notes/` del crate — risorse del pacchetto, che il build
//! script copia accanto al binario in sviluppo e il bundler mette in
//! `release-notes/` della cartella delle risorse di ogni sistema. Il processo
//! Rust le legge con `resource_dir()` ([`read`]) e dà alla webview una vista
//! tipizzata ([`view`]): il file non la raggiunge mai.
//!
//! Un documento è `{ "schemaVersion": 1, "releases": […] }`, con le versioni in
//! ordine decrescente; ogni versione ha `version`, `date`, `summary` e `items`,
//! e ogni voce `kind` — `integration`, `feature` o `fix` —, `title`, `text` e,
//! soltanto per un'integrazione, `agent`, un identificatore della tabella
//! chiusa degli adapter. Ciò che la forma non dice lo controlla
//! [`validate`]: l'ordine delle versioni, le date, i testi vuoti e l'agente
//! fuori posto. Un documento non valido vale come assente — la pagina lo dice
//! e l'applicazione tira avanti — mentre sono le prove sul contenuto vero, e
//! `scripts/release-notes.mjs` prima di un rilascio, a impedire che ne esca
//! uno.
//!
//! La pagina conta le novità sulle versioni successive a quella vista la
//! volta prima; senza una versione precedente, o quando dopo di lei non c'è
//! nulla da mostrare, mostra quelle della versione installata.

mod version;

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::agents::Agent;
use crate::settings;
pub use version::Precedence;

/// La versione dello schema scritta e compresa.
pub const SCHEMA_VERSION: u64 = 1;

/// La cartella delle note dentro le risorse del pacchetto.
pub const DIRECTORY: &str = "release-notes";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Document {
    schema_version: u64,
    releases: Vec<Release>,
}

/// Una versione con le sue note.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    pub version: String,
    /// `YYYY-MM-DD`, il giorno del rilascio.
    pub date: String,
    pub summary: String,
    pub items: Vec<Item>,
}

/// Che cosa annuncia una voce.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Un agente che Totum sa collegare.
    Integration,
    Feature,
    Fix,
}

/// Una voce delle note di una versione.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub kind: Kind,
    pub title: String,
    pub text: String,
    /// L'agente dell'integrazione: solo le integrazioni possono averlo.
    #[serde(default)]
    pub agent: Option<Agent>,
}

/// Le note lette e valide.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReleaseNotes {
    /// In ordine di versione decrescente, senza ripetizioni.
    pub releases: Vec<Release>,
}

/// Perché un documento non è delle note di rilascio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Invalid {
    /// Non ha la forma attesa: JSON rotto, un campo che manca o è
    /// sconosciuto, un valore fuori dal suo insieme — un `agent` fuori dalla
    /// tabella chiusa, per esempio.
    Shape(String),
    /// È di uno schema che questa versione non conosce: non si interpreta.
    Schema(u64),
    /// Ha la forma ma viola una regola: l'ordine delle versioni, una data, un
    /// testo vuoto, un `agent` su una voce che non è un'integrazione.
    Rule(String),
}

/// Perché le note non si sono potute leggere.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// Il file non c'è.
    Missing,
    /// C'è ma non si legge.
    Unreadable(String),
    /// Si legge ma non vale.
    Invalid(Invalid),
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => write!(f, "the file is not there"),
            Self::Unreadable(detail) => write!(f, "the file cannot be read: {detail}"),
            Self::Invalid(Invalid::Shape(detail)) => {
                write!(f, "not the expected document: {detail}")
            }
            Self::Invalid(Invalid::Schema(version)) => {
                write!(f, "schema {version} is not understood")
            }
            Self::Invalid(Invalid::Rule(detail)) => write!(f, "a rule is broken: {detail}"),
        }
    }
}

impl ReleaseNotes {
    /// Il documento delle note: la forma, lo schema e le regole. Uno schema che
    /// non è quello compreso non si interpreta.
    pub fn parse(document: &[u8]) -> Result<Self, Invalid> {
        let document: Document =
            serde_json::from_slice(document).map_err(|error| Invalid::Shape(error.to_string()))?;
        if document.schema_version != SCHEMA_VERSION {
            return Err(Invalid::Schema(document.schema_version));
        }
        validate(&document.releases)?;
        Ok(Self {
            releases: document.releases,
        })
    }

    /// Il documento dal file dato: assente, illeggibile o non valido lo dice.
    pub fn load(path: &Path) -> Result<Self, Unavailable> {
        let bytes = std::fs::read(path).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => Unavailable::Missing,
            _ => Unavailable::Unreadable(crate::io_detail(&error)),
        })?;
        Self::parse(&bytes).map_err(Unavailable::Invalid)
    }

    /// Se la versione data ha delle note: una voce con note nel documento.
    pub fn has_notes(&self, version: &str) -> bool {
        self.release(version)
            .is_some_and(|release| !release.items.is_empty())
    }

    /// La voce del documento per una versione, anche senza voci; i metadati di
    /// build non contano.
    fn release(&self, version: &str) -> Option<&Release> {
        let wanted = Precedence::parse(version)?;
        self.releases
            .iter()
            .find(|release| Precedence::parse(&release.version) == Some(wanted.clone()))
    }
}

/// Le regole che la forma del documento non dice.
fn validate(releases: &[Release]) -> Result<(), Invalid> {
    let mut earlier: Option<(&str, Precedence)> = None;
    for release in releases {
        let precedence = Precedence::parse(&release.version).ok_or_else(|| {
            Invalid::Rule(format!(
                "release \"{}\" is not a semantic version",
                release.version
            ))
        })?;
        // Dal più recente al più antico, senza ripetizioni.
        if let Some((name, before)) = &earlier
            && precedence >= *before
        {
            return Err(Invalid::Rule(format!(
                "release {} does not come after {}",
                release.version, name
            )));
        }
        if !calendar_date(&release.date) {
            return Err(Invalid::Rule(format!(
                "release {}: \"{}\" is not a calendar date (YYYY-MM-DD)",
                release.version, release.date
            )));
        }
        if release.summary.trim().is_empty() {
            return Err(Invalid::Rule(format!(
                "release {}: the summary is empty",
                release.version
            )));
        }
        for item in &release.items {
            if item.title.trim().is_empty() || item.text.trim().is_empty() {
                return Err(Invalid::Rule(format!(
                    "release {}: an item has an empty title or text",
                    release.version
                )));
            }
            if item.agent.is_some() && item.kind != Kind::Integration {
                return Err(Invalid::Rule(format!(
                    "release {}: only an integration can have an agent (\"{}\")",
                    release.version, item.title
                )));
            }
        }
        earlier = Some((&release.version, precedence));
    }
    Ok(())
}

/// Una data di calendario in forma `YYYY-MM-DD`.
fn calendar_date(date: &str) -> bool {
    let bytes = date.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let digits = |slice: &[u8]| slice.iter().all(|byte| byte.is_ascii_digit());
    if !(digits(&bytes[..4]) && digits(&bytes[5..7]) && digits(&bytes[8..])) {
        return false;
    }
    let Ok(year) = date[..4].parse::<u64>() else {
        return false;
    };
    let (Ok(month), Ok(day)) = (date[5..7].parse::<u64>(), date[8..].parse::<u64>()) else {
        return false;
    };
    if !(1..=12).contains(&month) || day == 0 {
        return false;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        _ => 28,
    };
    day <= days
}

/// Il file di una lingua nella cartella delle risorse.
fn file(resources: &Path, language: &str) -> PathBuf {
    resources.join(DIRECTORY).join(format!("{language}.json"))
}

/// Le note di una cartella di risorse, nella lingua data; se in quella lingua
/// mancano — assenti, illeggibili o non valide — l'inglese, che è anche la
/// lingua di ripiego dell'interfaccia.
pub fn read(resources: &Path, language: &str) -> Result<ReleaseNotes, Unavailable> {
    let first = ReleaseNotes::load(&file(resources, language));
    if language == settings::DEFAULT_LANGUAGE {
        return first;
    }
    first.or_else(|_| ReleaseNotes::load(&file(resources, settings::DEFAULT_LANGUAGE)))
}

/// Una versione verso la webview: le sue voci e la data del rilascio.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReleaseView {
    pub version: String,
    pub date: String,
    pub items: Vec<Item>,
}

impl From<&Release> for ReleaseView {
    fn from(release: &Release) -> Self {
        Self {
            version: release.version.clone(),
            date: release.date.clone(),
            items: release.items.clone(),
        }
    }
}

/// Quante voci di ogni genere fra le schede.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub integrations: usize,
    pub features: usize,
    pub fixes: usize,
}

/// Ciò che la pagina «What's new» mostra.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WhatsNewView {
    /// La versione in esecuzione.
    pub app_version: String,
    /// Quando la versione in esecuzione è stata avviata la prima volta su
    /// questo account: la data mostrata come «installed».
    pub installed_at_ms: Option<u64>,
    /// La versione le cui note sono state viste la volta prima, quando dopo di
    /// lei c'è qualcosa da mostrare: le novità si contano da lì.
    pub previous_version: Option<String>,
    /// Le voci delle versioni contate, per genere.
    pub counts: Counts,
    /// Il riassunto della versione installata, quando non si conta da una
    /// versione precedente.
    pub summary: Option<String>,
    /// Le schede: integrazioni e funzioni delle versioni contate.
    pub cards: Vec<Item>,
    /// La versione installata, con le sue note; `None` se non ne ha.
    pub installed: Option<ReleaseView>,
    /// Le versioni precedenti che hanno note, dalla più recente.
    pub earlier: Vec<ReleaseView>,
}

/// La pagina per la versione in esecuzione `running`, le note del pacchetto —
/// `None` se non si sono potute leggere — e ciò che `settings.json` ricorda:
/// la versione vista la volta prima e quando quella in esecuzione è stata
/// avviata la prima volta.
pub fn view(
    notes: Option<&ReleaseNotes>,
    running: &str,
    previous: Option<&str>,
    installed_at_ms: Option<u64>,
) -> WhatsNewView {
    let empty = ReleaseNotes::default();
    let notes = notes.unwrap_or(&empty);
    let current = Precedence::parse(running);
    // Le versioni successive a quella vista, fino a quella in esecuzione.
    let mut after: Vec<&Release> = Vec::new();
    if let (Some(previous), Some(current)) =
        (previous.and_then(Precedence::parse), current.as_ref())
    {
        after = notes
            .releases
            .iter()
            .filter(|release| {
                Precedence::parse(&release.version).is_some_and(|version| {
                    previous < version && version <= *current && !release.items.is_empty()
                })
            })
            .collect();
    }
    // Senza nulla dopo quella vista — alla prima esecuzione, o quando la
    // pagina è già stata vista per questa versione — si mostrano le note
    // della versione installata.
    let (counted, previous_version) = if after.is_empty() {
        (notes.release(running).into_iter().collect::<Vec<_>>(), None)
    } else {
        (after, previous.map(str::to_owned))
    };
    let from_previous = previous_version.is_some();
    let mut counts = Counts::default();
    for release in &counted {
        for item in &release.items {
            match item.kind {
                Kind::Integration => counts.integrations += 1,
                Kind::Feature => counts.features += 1,
                Kind::Fix => counts.fixes += 1,
            }
        }
    }
    // La versione installata ha una scheda soltanto con le sue note.
    let with_notes = notes
        .release(running)
        .filter(|release| !release.items.is_empty());
    WhatsNewView {
        app_version: running.to_owned(),
        installed_at_ms,
        previous_version,
        counts,
        // Il riassunto spetta alla versione installata quando non si conta
        // da una versione precedente.
        summary: if from_previous {
            None
        } else {
            with_notes.map(|release| release.summary.clone())
        },
        cards: counted
            .iter()
            .flat_map(|release| release.items.iter())
            .filter(|item| item.kind != Kind::Fix)
            .cloned()
            .collect(),
        installed: with_notes.map(ReleaseView::from),
        earlier: notes
            .releases
            .iter()
            .filter(|release| {
                !release.items.is_empty()
                    && Precedence::parse(&release.version)
                        .zip(current.as_ref())
                        .is_some_and(|(version, current)| version < *current)
            })
            .map(ReleaseView::from)
            .collect(),
    }
}

#[cfg(test)]
mod tests;
