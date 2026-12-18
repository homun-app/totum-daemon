//! Formati versionati minimi di `identity.json` e `controllers.json`.
//!
//! Entrambi i documenti sono oggetti JSON con i soli campi definiti qui. Un
//! campo sconosciuto, un campo duplicato, un tipo errato o un documento
//! troncato rendono il file inutilizzabile.
//!
//! `identity.json` ha due versioni comprese: la 1, scritta da D3, ammette il
//! solo stato `notInitialized`; la 2, scritta da D11, ammette il solo stato
//! `initialized`. La migrazione è soltanto in avanti e appartiene a
//! [`initialize`](super::initialize): un documento schema 2 con qualunque altro
//! stato è un rifiuto, mai un'identità presentata per assenza.
//!
//! I documenti non contengono chiavi, impronte o token: l'impronta deriva
//! dall'archivio delle chiavi e lo schema delle voci dei controller appartiene
//! a D12. Il modulo non conosce il file system e non modifica nulla.

use serde::{Deserialize, Serialize};

use super::{
    CONTROLLERS_SCHEMA_VERSION, IDENTITY_SCHEMA_VERSION, IDENTITY_V1_SCHEMA_VERSION, INITIAL_STATE,
    INITIALIZED_STATE,
};

/// Esito del parsing di `identity.json`.
pub(super) enum ParsedIdentity {
    /// Schema 1 con lo stato iniziale di D3.
    Initial,
    /// Schema 2 con lo stato iniziale di D11.
    Initialized,
    NonInitial {
        detail: String,
    },
    UnsupportedSchema {
        schema_version: u64,
    },
    Invalid {
        detail: String,
    },
}

/// Esito del parsing di `controllers.json`.
pub(super) enum ParsedControllers {
    Initial,
    /// Registro valido scritto dall'amministrazione locale (schema 2 da D10,
    /// schema 3 da D13 P2, schema 4 da N2).
    Registered,
    NonInitial {
        detail: String,
    },
    UnsupportedSchema {
        schema_version: u64,
    },
    Invalid {
        detail: String,
    },
}

#[derive(Deserialize)]
struct Header {
    #[serde(rename = "schemaVersion")]
    schema_version: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdentityDocument {
    #[serde(rename = "schemaVersion")]
    _schema_version: u64,
    state: String,
}

/// Impone la forma oggetto prima di interpretare lo schema.
///
/// La deserializzazione derivata accetterebbe una sequenza posizionale, per
/// esempio `[1]`; i formati ammettono soltanto l'oggetto. Il controllo guarda
/// il primo carattere dopo lo spazio JSON bianco senza costruire un valore
/// intermedio, quindi i campi duplicati restano visibili e vengono rifiutati.
pub(super) fn is_object(bytes: &[u8]) -> bool {
    matches!(
        bytes
            .iter()
            .copied()
            .find(|byte| !matches!(byte, b' ' | b'\t' | b'\n' | b'\r')),
        Some(b'{')
    )
}

pub(super) fn schema_version(bytes: &[u8]) -> Option<u64> {
    serde_json::from_slice::<Header>(bytes)
        .ok()
        .map(|header| header.schema_version)
}

pub(super) fn parse_identity(bytes: &[u8]) -> ParsedIdentity {
    if !is_object(bytes) {
        return ParsedIdentity::Invalid {
            detail: "atteso un oggetto JSON in posizione di documento".to_owned(),
        };
    }
    let Some(version) = schema_version(bytes) else {
        return ParsedIdentity::Invalid {
            detail: "intestazione schemaVersion non valida".to_owned(),
        };
    };
    if version == IDENTITY_V1_SCHEMA_VERSION {
        return parse_identity_v1(bytes);
    }
    if version == IDENTITY_SCHEMA_VERSION {
        return parse_identity_v2(bytes);
    }
    ParsedIdentity::UnsupportedSchema {
        schema_version: version,
    }
}

fn parse_identity_v1(bytes: &[u8]) -> ParsedIdentity {
    let document: IdentityDocument = match serde_json::from_slice(bytes) {
        Ok(document) => document,
        Err(error) => {
            return ParsedIdentity::Invalid {
                detail: error.to_string(),
            };
        }
    };
    if document.state == INITIAL_STATE {
        ParsedIdentity::Initial
    } else {
        ParsedIdentity::NonInitial {
            detail: format!("stato {:?} diverso da {INITIAL_STATE:?}", document.state),
        }
    }
}

fn parse_identity_v2(bytes: &[u8]) -> ParsedIdentity {
    let document: IdentityDocument = match serde_json::from_slice(bytes) {
        Ok(document) => document,
        Err(error) => {
            return ParsedIdentity::Invalid {
                detail: error.to_string(),
            };
        }
    };
    if document.state == INITIALIZED_STATE {
        ParsedIdentity::Initialized
    } else {
        ParsedIdentity::Invalid {
            detail: format!(
                "schema {IDENTITY_SCHEMA_VERSION} ammette soltanto lo stato \
                 {INITIALIZED_STATE:?}, trovato {:?}",
                document.state
            ),
        }
    }
}

pub(super) fn parse_controllers(bytes: &[u8]) -> ParsedControllers {
    // Lo schema delle voci appartiene al registro: la classificazione è la
    // stessa di `controller_registry::parse`, così ogni versione compresa lì
    // resta compresa anche qui.
    match crate::controller_registry::parse(bytes) {
        crate::controller_registry::Parsed::Initial => ParsedControllers::Initial,
        crate::controller_registry::Parsed::Registered(_) => ParsedControllers::Registered,
        crate::controller_registry::Parsed::NonInitialV1 { detail } => {
            ParsedControllers::NonInitial { detail }
        }
        crate::controller_registry::Parsed::UnsupportedSchema { schema_version } => {
            ParsedControllers::UnsupportedSchema { schema_version }
        }
        crate::controller_registry::Parsed::Invalid { detail } => {
            ParsedControllers::Invalid { detail }
        }
    }
}

/// Documento iniziale di `identity.json`: schema 2, stato `initialized`.
#[derive(Serialize)]
struct OutgoingIdentity {
    #[serde(rename = "schemaVersion")]
    schema_version: u64,
    state: &'static str,
}

/// Documento iniziale di `controllers.json`.
#[derive(Serialize)]
struct OutgoingControllers {
    #[serde(rename = "schemaVersion")]
    schema_version: u64,
    #[serde(rename = "grantRevision")]
    grant_revision: u64,
    controllers: [serde_json::Value; 0],
}

pub(super) fn serialize_identity() -> Result<Vec<u8>, super::IdentityError> {
    let document = OutgoingIdentity {
        schema_version: IDENTITY_SCHEMA_VERSION,
        state: INITIALIZED_STATE,
    };
    serde_json::to_vec(&document)
        .map(|mut bytes| {
            bytes.push(b'\n');
            bytes
        })
        .map_err(|error| super::IdentityError::Serialize {
            detail: error.to_string(),
        })
}

pub(super) fn serialize_controllers() -> Result<Vec<u8>, super::IdentityError> {
    let document = OutgoingControllers {
        schema_version: CONTROLLERS_SCHEMA_VERSION,
        grant_revision: 0,
        controllers: [],
    };
    serde_json::to_vec(&document)
        .map(|mut bytes| {
            bytes.push(b'\n');
            bytes
        })
        .map_err(|error| super::IdentityError::Serialize {
            detail: error.to_string(),
        })
}
