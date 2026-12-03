//! Adapter abilitati localmente, schema 1 (D10).
//!
//! Il documento elenca soltanto gli adapter che l'amministrazione locale ha
//! abilitato, con un nome stabile e il percorso assoluto del programma. In D10
//! l'unico nome ammesso è quello dell'adapter di riferimento sintetico: nessun
//! adapter di prodotto è pubblico e nessun agente reale viene collegato.
//!
//! Il file non è il catalogo di D7 e non dichiara capacità: abilitare un
//! percorso non dimostra che il programma esista, che sia eseguibile o che
//! l'agente sia controllabile. `totum agents` distingue lo stato rilevato dal
//! file system da quello configurato e non attribuisce mai capacità non
//! dichiarate.

use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use super::AdminError;

/// Nome del file degli adapter abilitati nella radice di stato.
pub const ADAPTERS_FILE: &str = "adapters.json";
/// Versione dello schema compresa e scritta da questo incremento.
pub const ADAPTERS_SCHEMA_VERSION: u64 = 1;
/// Unico adapter ammesso in D10: il riferimento sintetico di D6.
pub const REFERENCE_ADAPTER: &str = "reference";
/// Massima lunghezza di un percorso di programma.
pub const MAX_PROGRAM_CHARS: usize = 4096;

/// Voce di un adapter abilitato.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdapterEntry {
    /// Nome stabile dell'adapter.
    pub name: String,
    /// Percorso assoluto del programma, senza argomenti.
    pub program: String,
    /// Revisione della voce, che avanza quando il percorso cambia.
    pub revision: u64,
}

/// Insieme degli adapter abilitati, in ordine di nome.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Adapters {
    entries: Vec<AdapterEntry>,
}

impl Adapters {
    /// Insieme vuoto.
    pub fn empty() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Voci in ordine di nome.
    pub fn entries(&self) -> &[AdapterEntry] {
        &self.entries
    }

    /// Voce con quel nome.
    pub fn get(&self, name: &str) -> Option<&AdapterEntry> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    /// Abilita il programma per un adapter ammesso.
    ///
    /// Un percorso identico non cambia nulla; un percorso diverso sostituisce
    /// la voce e ne avanza la revisione. Il nome deve essere quello dell'adapter
    /// di riferimento: l'incremento non configura adapter di prodotto.
    pub fn enable(&mut self, name: &str, program: &str) -> Result<AdapterChange, AdminError> {
        if name != REFERENCE_ADAPTER {
            return Err(AdminError::Adapters {
                detail: format!(
                    "adapter {name:?} non ammesso: in D10 esiste soltanto {REFERENCE_ADAPTER:?}"
                ),
            });
        }
        validate_program(program)?;
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.name == name) {
            if entry.program == program {
                return Ok(AdapterChange {
                    name: name.to_owned(),
                    revision: entry.revision,
                    changed: false,
                });
            }
            entry.program = program.to_owned();
            entry.revision = entry.revision.checked_add(1).ok_or(AdminError::Adapters {
                detail: "revisione dell'adapter al massimo".to_owned(),
            })?;
            return Ok(AdapterChange {
                name: name.to_owned(),
                revision: entry.revision,
                changed: true,
            });
        }
        self.entries.push(AdapterEntry {
            name: name.to_owned(),
            program: program.to_owned(),
            revision: 1,
        });
        self.entries
            .sort_by(|left, right| left.name.cmp(&right.name));
        Ok(AdapterChange {
            name: name.to_owned(),
            revision: 1,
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
            detected: Path::new(&entry.program).is_file(),
            configured: true,
            linked: false,
            controllable: false,
        })
        .collect()
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AdaptersDocument {
    schema_version: u64,
    adapters: Vec<AdapterEntry>,
}

/// Interpreta il documento degli adapter; l'assenza è gestita dal chiamante.
pub(super) fn parse(bytes: &[u8]) -> Result<Adapters, AdminError> {
    let document: AdaptersDocument =
        serde_json::from_slice(bytes).map_err(|error| AdminError::Adapters {
            detail: error.to_string(),
        })?;
    if document.schema_version != ADAPTERS_SCHEMA_VERSION {
        return Err(AdminError::UnsupportedSchema {
            file: ADAPTERS_FILE.to_owned(),
            schema_version: document.schema_version,
        });
    }
    let mut adapters = Adapters::empty();
    for entry in document.adapters {
        validate_program(&entry.program)?;
        if entry.name != REFERENCE_ADAPTER {
            return Err(AdminError::Adapters {
                detail: format!("adapter {:?} non ammesso in D10", entry.name),
            });
        }
        if adapters.get(&entry.name).is_some() {
            return Err(AdminError::Adapters {
                detail: format!("adapter {:?} duplicato", entry.name),
            });
        }
        adapters.entries.push(entry);
    }
    adapters
        .entries
        .sort_by(|left, right| left.name.cmp(&right.name));
    Ok(adapters)
}

/// Serializza gli adapter in forma canonica, con un solo a capo finale.
pub(super) fn serialize(adapters: &Adapters) -> Result<Vec<u8>, AdminError> {
    let document = AdaptersDocument {
        schema_version: ADAPTERS_SCHEMA_VERSION,
        adapters: adapters.entries.clone(),
    };
    let mut bytes = serde_json::to_vec(&document).map_err(|error| AdminError::Adapters {
        detail: error.to_string(),
    })?;
    bytes.push(b'\n');
    Ok(bytes)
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
