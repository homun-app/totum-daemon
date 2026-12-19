//! Adapter abilitati localmente, schemi 1 e 2 (D10, M7.1).
//!
//! Il documento elenca soltanto gli adapter che l'amministrazione locale ha
//! abilitato, con un nome stabile e il percorso assoluto del programma. Lo
//! schema 1, di D10, ammette il solo adapter di riferimento sintetico, senza
//! argomenti; lo schema 2 (M7.1, AD-035) aggiunge prodotto, superficie tecnica
//! e argomenti a ogni voce. I nomi ammessi sono quelli di [`declared_identity`]:
//! `reference`, `claude-code`, `zcode` (AD-049) e `gemini-cli` (N4, AD-059),
//! l'adapter ACP con il profilo di Gemini CLI.
//!
//! Il file non è il catalogo di D7 e non dichiara capacità: abilitare un
//! percorso non dimostra che il programma esista, che sia eseguibile o che
//! l'agente sia controllabile. Prodotto e superficie devono coincidere con
//! quelli che l'adapter dichiara nel proprio `adapterHello`: l'host li
//! confronta all'avvio e un adapter incoerente non diventa pronto.
//! `totum agents` distingue lo stato rilevato dal file system da quello
//! configurato e non attribuisce mai capacità non dichiarate.

use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use super::AdminError;

/// Nome del file degli adapter abilitati nella radice di stato.
pub const ADAPTERS_FILE: &str = "adapters.json";
/// Schema di D10, ancora valido: il solo riferimento, senza argomenti.
pub const ADAPTERS_SCHEMA_VERSION: u64 = 1;
/// Schema 2 di M7.1: prodotto, superficie e argomenti per voce.
pub const ADAPTERS_SCHEMA_VERSION_PRODUCT: u64 = 2;
/// Adapter sintetico di D6.
pub const REFERENCE_ADAPTER: &str = "reference";
/// Adapter di prodotto di Claude Code, privato: il repository pubblico lo
/// avvia soltanto e non ne contiene il sorgente.
pub const CLAUDE_CODE_ADAPTER: &str = "claude-code";
/// Adapter di prodotto di ZCode, privato: il repository pubblico lo avvia
/// soltanto e non ne contiene il sorgente.
pub const ZCODE_ADAPTER: &str = "zcode";
/// Adapter ACP con il profilo di Gemini CLI (AD-056, AD-059): nel repository
/// pubblico, dichiara `gemini-cli` sulla superficie `acp` e dal N4 avvia
/// sessioni per conto di un controller.
pub const GEMINI_CLI_ADAPTER: &str = "gemini-cli";
/// Massima lunghezza di un percorso di programma.
pub const MAX_PROGRAM_CHARS: usize = 4096;
/// Massimo numero di argomenti di una voce.
pub const MAX_ARGUMENTS: usize = 32;
/// Massima lunghezza di un argomento, in byte.
pub const MAX_ARGUMENT_BYTES: usize = 4096;

const REFERENCE_PRODUCT: &str = "reference";
const REFERENCE_SURFACE: &str = "synthetic";
const CLAUDE_CODE_PRODUCT: &str = "claude-code";
const CLAUDE_CODE_SURFACE: &str = "cli";
const ZCODE_PRODUCT: &str = "zcode";
const ZCODE_SURFACE: &str = "app-server";
const GEMINI_CLI_PRODUCT: &str = "gemini-cli";
const GEMINI_CLI_SURFACE: &str = "acp";

/// I nomi ammessi, in ordine: la tabella chiusa di [`declared_identity`].
pub const ADMITTED_ADAPTERS: [&str; 4] = [
    REFERENCE_ADAPTER,
    CLAUDE_CODE_ADAPTER,
    ZCODE_ADAPTER,
    GEMINI_CLI_ADAPTER,
];

/// Prodotto e superficie tecnica che un adapter ammesso dichiara nel proprio
/// `adapterHello`. Un nome fuori da questa tabella non è abilitabile e non
/// viene avviato dall'hub residente.
pub fn declared_identity(name: &str) -> Option<(&'static str, &'static str)> {
    match name {
        REFERENCE_ADAPTER => Some((REFERENCE_PRODUCT, REFERENCE_SURFACE)),
        CLAUDE_CODE_ADAPTER => Some((CLAUDE_CODE_PRODUCT, CLAUDE_CODE_SURFACE)),
        ZCODE_ADAPTER => Some((ZCODE_PRODUCT, ZCODE_SURFACE)),
        GEMINI_CLI_ADAPTER => Some((GEMINI_CLI_PRODUCT, GEMINI_CLI_SURFACE)),
        _ => None,
    }
}

/// I nomi ammessi come elenco — `a, b, c e d` — per i messaggi d'uso e di
/// diagnosi che li nominano.
pub fn admitted_names() -> String {
    let (last, head) = ADMITTED_ADAPTERS.split_last().expect("almeno un adapter");
    format!("{} e {last}", head.join(", "))
}

/// Voce di un adapter abilitato, normalizzata: prodotto e superficie sono
/// quelli dichiarati dal nome, anche quando il documento è lo schema 1.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdapterEntry {
    /// Nome stabile dell'adapter.
    pub name: String,
    /// Percorso assoluto del programma.
    pub program: String,
    /// Prodotto dichiarato nell'hello.
    pub product: String,
    /// Superficie tecnica dichiarata nell'hello.
    pub surface: String,
    /// Argomenti passati verbatim al programma.
    pub arguments: Vec<String>,
    /// Revisione della voce, che avanza quando percorso o argomenti cambiano.
    pub revision: u64,
}

/// Insieme degli adapter abilitati, in ordine di nome, con lo schema del
/// documento da cui proviene o che ha fatto avanzare l'ultima abilitazione.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Adapters {
    schema_version: u64,
    entries: Vec<AdapterEntry>,
}

impl Default for Adapters {
    fn default() -> Self {
        Self::empty()
    }
}

impl Adapters {
    /// Insieme vuoto, nello schema 1.
    pub fn empty() -> Self {
        Self {
            schema_version: ADAPTERS_SCHEMA_VERSION,
            entries: Vec::new(),
        }
    }

    /// Schema del documento: 1 finché si abilitano soltanto riferimenti.
    pub fn schema_version(&self) -> u64 {
        self.schema_version
    }

    /// Voci in ordine di nome.
    pub fn entries(&self) -> &[AdapterEntry] {
        &self.entries
    }

    /// Voce con quel nome.
    pub fn get(&self, name: &str) -> Option<&AdapterEntry> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    /// Abilita il programma e gli argomenti di un adapter ammesso.
    ///
    /// Prodotto e superficie sono quelli della tabella di
    /// [`declared_identity`]. Percorso e argomenti identici non cambiano
    /// nulla; una voce diversa sostituisce e avanza la revisione. La prima
    /// voce diversa dal riferimento porta il documento allo schema 2.
    pub fn enable(
        &mut self,
        name: &str,
        program: &str,
        arguments: &[String],
    ) -> Result<AdapterChange, AdminError> {
        if declared_identity(name).is_none() {
            return Err(AdminError::Adapters {
                detail: format!(
                    "adapter {name:?} non ammesso: esistono soltanto {}",
                    admitted_names()
                ),
            });
        }
        validate_program(program)?;
        validate_arguments(name, arguments)?;
        let changed = if let Some(entry) = self.entries.iter_mut().find(|entry| entry.name == name)
        {
            if entry.program == program && entry.arguments == arguments {
                return Ok(AdapterChange {
                    name: name.to_owned(),
                    revision: entry.revision,
                    changed: false,
                });
            }
            entry.program = program.to_owned();
            entry.arguments = arguments.to_vec();
            entry.revision = entry.revision.checked_add(1).ok_or(AdminError::Adapters {
                detail: "revisione dell'adapter al massimo".to_owned(),
            })?;
            entry.revision
        } else {
            let (product, surface) = declared_identity(name).expect("nome già verificato");
            self.entries.push(AdapterEntry {
                name: name.to_owned(),
                program: program.to_owned(),
                product: product.to_owned(),
                surface: surface.to_owned(),
                arguments: arguments.to_vec(),
                revision: 1,
            });
            self.entries
                .sort_by(|left, right| left.name.cmp(&right.name));
            1
        };
        if name != REFERENCE_ADAPTER {
            self.schema_version = ADAPTERS_SCHEMA_VERSION_PRODUCT;
        }
        Ok(AdapterChange {
            name: name.to_owned(),
            revision: changed,
            changed: true,
        })
    }

    /// Toglie un adapter dall'insieme (AD-054): l'inverso di [`enable`].
    ///
    /// La revisione riportata è quella che la voce aveva, più uno, come quella
    /// di un'abilitazione che cambia una voce: l'evento pubblicato per la
    /// voce tolta porta una revisione maggiore dell'ultima che l'ha abilitata.
    /// È idempotente: una voce assente non è un errore e non cambia nulla. Lo
    /// schema del documento non torna indietro, come per le migrazioni.
    pub fn disable(&mut self, name: &str) -> Result<AdapterChange, AdminError> {
        if declared_identity(name).is_none() {
            return Err(AdminError::Adapters {
                detail: format!(
                    "adapter {name:?} non ammesso: esistono soltanto {}",
                    admitted_names()
                ),
            });
        }
        let Some(index) = self.entries.iter().position(|entry| entry.name == name) else {
            return Ok(AdapterChange {
                name: name.to_owned(),
                revision: 0,
                changed: false,
            });
        };
        let removed = self.entries.remove(index);
        let revision = removed
            .revision
            .checked_add(1)
            .ok_or(AdminError::Adapters {
                detail: "revisione dell'adapter al massimo".to_owned(),
            })?;
        Ok(AdapterChange {
            name: removed.name,
            revision,
            changed: true,
        })
    }
}

/// Esito di un'abilitazione.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdapterChange {
    /// Nome dell'adapter.
    pub name: String,
    /// Revisione dopo l'operazione.
    pub revision: u64,
    /// Falso quando la voce era già identica.
    pub changed: bool,
}

/// Stato osservato di un agente, con i quattro livelli del piano.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentStatus {
    /// Nome dell'adapter.
    pub name: String,
    /// Percorso configurato.
    pub program: Option<String>,
    /// Prodotto dichiarato nell'hello.
    pub product: String,
    /// Superficie tecnica dichiarata nell'hello.
    pub surface: String,
    /// Numero di argomenti configurati.
    pub argument_count: usize,
    /// Il percorso configurato esiste come file regolare.
    pub detected: bool,
    /// L'adapter è abilitato nella configurazione locale.
    pub configured: bool,
    /// Un controller è collegato all'agente (mai in D10).
    pub linked: bool,
    /// Totum può gestire una sessione avviata da sé (mai in D10).
    pub controllable: bool,
}

impl AgentStatus {
    /// Etichetta compatta dei quattro stati.
    pub fn states(&self) -> String {
        let mut states = Vec::new();
        if self.detected {
            states.push("detected");
        }
        if self.configured {
            states.push("configured");
        }
        if self.linked {
            states.push("linked");
        }
        if self.controllable {
            states.push("controllable");
        }
        if states.is_empty() {
            "sconosciuto".to_owned()
        } else {
            states.join(", ")
        }
    }
}

/// Stati osservati per le voci configurate.
///
/// `linked` e `controllable` restano falsi: D10 non collega controller e non
/// gestisce sessioni. Un percorso mancante non viene corretto né rimosso.
pub fn agents(adapters: &Adapters) -> Vec<AgentStatus> {
    adapters
        .entries()
        .iter()
        .map(|entry| AgentStatus {
            name: entry.name.clone(),
            program: Some(entry.program.clone()),
            product: entry.product.clone(),
            surface: entry.surface.clone(),
            argument_count: entry.arguments.len(),
            detected: Path::new(&entry.program).is_file(),
            configured: true,
            linked: false,
            controllable: false,
        })
        .collect()
}

/// Solo la versione dello schema, per scegliere la forma del documento.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SchemaProbe {
    schema_version: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DocumentV1 {
    /// Presente e verificato dal sondaggio: qui serve solo alla forma.
    #[serde(rename = "schemaVersion")]
    _schema_version: u64,
    adapters: Vec<EntryV1>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EntryV1 {
    name: String,
    program: String,
    revision: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DocumentV2 {
    /// Presente e verificato dal sondaggio: qui serve solo alla forma.
    #[serde(rename = "schemaVersion")]
    _schema_version: u64,
    adapters: Vec<EntryV2>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EntryV2 {
    name: String,
    program: String,
    product: String,
    surface: String,
    arguments: Vec<String>,
    revision: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DocumentV1Out {
    schema_version: u64,
    adapters: Vec<EntryV1Out>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EntryV1Out {
    name: String,
    program: String,
    revision: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DocumentV2Out {
    schema_version: u64,
    adapters: Vec<EntryV2Out>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EntryV2Out {
    name: String,
    program: String,
    product: String,
    surface: String,
    arguments: Vec<String>,
    revision: u64,
}

/// Interpreta il documento degli adapter; l'assenza è gestita dal chiamante.
pub(super) fn parse(bytes: &[u8]) -> Result<Adapters, AdminError> {
    let probe: SchemaProbe = serde_json::from_slice(bytes).map_err(document_error)?;
    match probe.schema_version {
        ADAPTERS_SCHEMA_VERSION => parse_v1(bytes),
        ADAPTERS_SCHEMA_VERSION_PRODUCT => parse_v2(bytes),
        other => Err(AdminError::UnsupportedSchema {
            file: ADAPTERS_FILE.to_owned(),
            schema_version: other,
        }),
    }
}

fn parse_v1(bytes: &[u8]) -> Result<Adapters, AdminError> {
    let document: DocumentV1 = serde_json::from_slice(bytes).map_err(document_error)?;
    let mut adapters = Adapters::empty();
    for entry in document.adapters {
        if entry.name != REFERENCE_ADAPTER {
            return Err(AdminError::Adapters {
                detail: format!(
                    "adapter {:?} non ammesso nello schema 1: esiste soltanto \
                     {REFERENCE_ADAPTER:?}",
                    entry.name
                ),
            });
        }
        validate_program(&entry.program)?;
        push_entry(
            &mut adapters,
            AdapterEntry {
                name: entry.name,
                program: entry.program,
                product: REFERENCE_PRODUCT.to_owned(),
                surface: REFERENCE_SURFACE.to_owned(),
                arguments: Vec::new(),
                revision: entry.revision,
            },
        )?;
    }
    Ok(adapters)
}

fn parse_v2(bytes: &[u8]) -> Result<Adapters, AdminError> {
    let document: DocumentV2 = serde_json::from_slice(bytes).map_err(document_error)?;
    let mut adapters = Adapters::empty();
    adapters.schema_version = ADAPTERS_SCHEMA_VERSION_PRODUCT;
    for entry in document.adapters {
        let Some((product, surface)) = declared_identity(&entry.name) else {
            return Err(AdminError::Adapters {
                detail: format!(
                    "adapter {:?} non ammesso: esistono soltanto {}",
                    entry.name,
                    admitted_names()
                ),
            });
        };
        if entry.product != product {
            return Err(AdminError::Adapters {
                detail: format!(
                    "adapter {:?} dichiara il prodotto {:?}, non {:?}",
                    entry.name, entry.product, product
                ),
            });
        }
        if entry.surface != surface {
            return Err(AdminError::Adapters {
                detail: format!(
                    "adapter {:?} dichiara la superficie {:?}, non {:?}",
                    entry.name, entry.surface, surface
                ),
            });
        }
        validate_program(&entry.program)?;
        validate_arguments(&entry.name, &entry.arguments)?;
        push_entry(
            &mut adapters,
            AdapterEntry {
                name: entry.name,
                program: entry.program,
                product: entry.product,
                surface: entry.surface,
                arguments: entry.arguments,
                revision: entry.revision,
            },
        )?;
    }
    Ok(adapters)
}

fn push_entry(adapters: &mut Adapters, entry: AdapterEntry) -> Result<(), AdminError> {
    if adapters.get(&entry.name).is_some() {
        return Err(AdminError::Adapters {
            detail: format!("adapter {:?} duplicato", entry.name),
        });
    }
    adapters.entries.push(entry);
    adapters
        .entries
        .sort_by(|left, right| left.name.cmp(&right.name));
    Ok(())
}

/// Serializza gli adapter nello schema che il documento ha raggiunto, con un
/// solo a capo finale.
pub(super) fn serialize(adapters: &Adapters) -> Result<Vec<u8>, AdminError> {
    let document = match adapters.schema_version {
        ADAPTERS_SCHEMA_VERSION => {
            let mut entries = Vec::with_capacity(adapters.entries.len());
            for entry in &adapters.entries {
                if entry.product != REFERENCE_PRODUCT
                    || entry.surface != REFERENCE_SURFACE
                    || !entry.arguments.is_empty()
                {
                    return Err(AdminError::Adapters {
                        detail: format!("adapter {:?} non scrivibile nello schema 1", entry.name),
                    });
                }
                entries.push(EntryV1Out {
                    name: entry.name.clone(),
                    program: entry.program.clone(),
                    revision: entry.revision,
                });
            }
            serde_json::to_vec(&DocumentV1Out {
                schema_version: ADAPTERS_SCHEMA_VERSION,
                adapters: entries,
            })
        }
        ADAPTERS_SCHEMA_VERSION_PRODUCT => serde_json::to_vec(&DocumentV2Out {
            schema_version: ADAPTERS_SCHEMA_VERSION_PRODUCT,
            adapters: adapters
                .entries
                .iter()
                .map(|entry| EntryV2Out {
                    name: entry.name.clone(),
                    program: entry.program.clone(),
                    product: entry.product.clone(),
                    surface: entry.surface.clone(),
                    arguments: entry.arguments.clone(),
                    revision: entry.revision,
                })
                .collect(),
        }),
        other => {
            return Err(AdminError::Adapters {
                detail: format!("schema {other} non scrivibile"),
            });
        }
    }
    .map_err(document_error)?;
    let mut bytes = document;
    bytes.push(b'\n');
    Ok(bytes)
}

fn document_error(error: serde_json::Error) -> AdminError {
    AdminError::Adapters {
        detail: error.to_string(),
    }
}

fn validate_program(program: &str) -> Result<(), AdminError> {
    let path = Path::new(program);
    if program.is_empty() || program.chars().count() > MAX_PROGRAM_CHARS {
        return Err(AdminError::Adapters {
            detail: format!("percorso vuoto o oltre {MAX_PROGRAM_CHARS} caratteri"),
        });
    }
    if !path.is_absolute() {
        return Err(AdminError::Adapters {
            detail: "il percorso del programma deve essere assoluto".to_owned(),
        });
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(AdminError::Adapters {
            detail: "il percorso del programma non può contenere `..`".to_owned(),
        });
    }
    Ok(())
}

fn validate_arguments(name: &str, arguments: &[String]) -> Result<(), AdminError> {
    if name == REFERENCE_ADAPTER && !arguments.is_empty() {
        return Err(AdminError::Adapters {
            detail: format!("{REFERENCE_ADAPTER:?} non accetta argomenti"),
        });
    }
    if arguments.len() > MAX_ARGUMENTS {
        return Err(AdminError::Adapters {
            detail: format!("argomenti oltre {MAX_ARGUMENTS}"),
        });
    }
    for argument in arguments {
        if argument.len() > MAX_ARGUMENT_BYTES {
            return Err(AdminError::Adapters {
                detail: format!("argomento oltre {MAX_ARGUMENT_BYTES} byte"),
            });
        }
        if argument.contains('\0') {
            return Err(AdminError::Adapters {
                detail: "un argomento contiene NUL".to_owned(),
            });
        }
    }
    Ok(())
}
