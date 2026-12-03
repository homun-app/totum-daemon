//! Policy dell'hub, schema 1 (D10).
//!
//! Il documento conserva soltanto ciò che AD-019 usa davvero: una classe per
//! impronta dell'azione e un minimo per tipo di richiesta. Una classe assente o
//! un'azione non elencata valgono `high`; la conferma esplicita resta fissata a
//! `high` dalla decisione e non è configurabile in questo incremento.
//!
//! Le impronte sono valori esadecimali con lo stesso formato di
//! [`ActionDigest`](totum_contract::surface_b::ActionDigest). Il documento non
//! contiene nomi di azione, prompt, percorsi o altri contenuti.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use totum_contract::surface_b::{ActionDigest, RequestKind, RiskClass};

use crate::authz;

use super::AdminError;

/// Nome del file della policy nella radice di stato.
pub const POLICY_FILE: &str = "policy.json";
/// Versione dello schema compresa e scritta da questo incremento.
pub const POLICY_SCHEMA_VERSION: u64 = 1;

/// Policy locale modificabile dall'amministrazione.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdminPolicy {
    actions: BTreeMap<String, RiskClass>,
    approval_minimum: RiskClass,
    input_minimum: RiskClass,
}

impl Default for AdminPolicy {
    fn default() -> Self {
        Self::conservative()
    }
}

impl AdminPolicy {
    /// Policy senza azioni note e con entrambi i minimi a `high`.
    pub fn conservative() -> Self {
        Self {
            actions: BTreeMap::new(),
            approval_minimum: RiskClass::High,
            input_minimum: RiskClass::High,
        }
    }

    /// Classi assegnate alle impronte delle azioni.
    pub fn actions(&self) -> &BTreeMap<String, RiskClass> {
        &self.actions
    }

    /// Minimo della policy per il tipo di richiesta.
    pub fn minimum(&self, kind: RequestKind) -> RiskClass {
        match kind {
            RequestKind::Approval => self.approval_minimum,
            RequestKind::Input => self.input_minimum,
        }
    }

    /// Assegna una classe a un'impronta, sostituendo l'eventuale voce.
    pub fn with_action(mut self, digest: ActionDigest, class: RiskClass) -> Self {
        self.actions.insert(digest.as_str().to_owned(), class);
        self
    }

    /// Assegna una classe partendo dall'impronta testuale, validandola.
    pub fn with_action_digest(self, digest: &str, class: RiskClass) -> Result<Self, AdminError> {
        let digest = ActionDigest::new(digest).map_err(|error| AdminError::Policy {
            detail: format!("impronta di azione non valida: {error}"),
        })?;
        Ok(self.with_action(digest, class))
    }

    /// Fissa il minimo per il tipo di richiesta.
    pub fn with_minimum(mut self, kind: RequestKind, class: RiskClass) -> Self {
        match kind {
            RequestKind::Approval => self.approval_minimum = class,
            RequestKind::Input => self.input_minimum = class,
        }
        self
    }

    /// Policy di [`authz`] equivalente, pronta per l'ammissione.
    pub fn to_authz(&self) -> authz::Policy {
        let mut policy = authz::Policy::conservative()
            .with_minimum(RequestKind::Approval, self.approval_minimum)
            .with_minimum(RequestKind::Input, self.input_minimum);
        for (digest, class) in &self.actions {
            if let Ok(digest) = ActionDigest::new(digest.clone()) {
                policy = policy.with_action_class(&digest, *class);
            }
        }
        policy
    }

    /// Indica se `next` allenta la policy rispetto a `self`: una classe più
    /// bassa per un'impronta già elencata, un'impronta nuova sotto `high`, o un
    /// minimo più basso. Una policy più severa o identica non richiede conferma.
    pub fn widens(&self, next: &AdminPolicy) -> bool {
        let actions_widen = next.actions.iter().any(|(digest, class)| {
            let current = self.actions.get(digest).copied().unwrap_or(RiskClass::High);
            *class < current
        });
        actions_widen
            || next.approval_minimum < self.approval_minimum
            || next.input_minimum < self.input_minimum
    }

    /// Rappresentazione testuale stabile per la CLI.
    pub fn describe(&self) -> String {
        let mut lines = Vec::new();
        for (digest, class) in &self.actions {
            lines.push(format!("azione {digest}: {}", risk_class_name(*class)));
        }
        lines.push(format!(
            "minimo approvazioni: {}",
            risk_class_name(self.approval_minimum)
        ));
        lines.push(format!(
            "minimo input: {}",
            risk_class_name(self.input_minimum)
        ));
        lines.join("\n")
    }
}

/// Nome stabile di un tipo di richiesta.
pub fn request_kind_name(kind: RequestKind) -> &'static str {
    match kind {
        RequestKind::Approval => "approval",
        RequestKind::Input => "input",
    }
}

/// Nome stabile di una classe di rischio.
pub fn risk_class_name(class: RiskClass) -> &'static str {
    match class {
        RiskClass::Low => "low",
        RiskClass::Medium => "medium",
        RiskClass::High => "high",
    }
}

/// Legge una classe dal formato della CLI.
pub fn parse_risk_class(value: &str) -> Option<RiskClass> {
    match value {
        "low" => Some(RiskClass::Low),
        "medium" => Some(RiskClass::Medium),
        "high" => Some(RiskClass::High),
        _ => None,
    }
}

/// Legge il tipo di richiesta dal formato della CLI.
pub fn parse_request_kind(value: &str) -> Option<RequestKind> {
    match value {
        "approval" => Some(RequestKind::Approval),
        "input" => Some(RequestKind::Input),
        _ => None,
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PolicyDocument {
    schema_version: u64,
    actions: Vec<ActionRule>,
    minimums: Minimums,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ActionRule {
    digest: String,
    class: RiskClass,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Minimums {
    approval: RiskClass,
    input: RiskClass,
}

/// Interpreta il documento della policy; l'assenza è gestita dal chiamante.
pub(super) fn parse(bytes: &[u8]) -> Result<AdminPolicy, AdminError> {
    let document: PolicyDocument =
        serde_json::from_slice(bytes).map_err(|error| AdminError::Policy {
            detail: error.to_string(),
        })?;
    if document.schema_version != POLICY_SCHEMA_VERSION {
        return Err(AdminError::UnsupportedSchema {
            file: POLICY_FILE.to_owned(),
            schema_version: document.schema_version,
        });
    }
    let mut actions = BTreeMap::new();
    for rule in document.actions {
        ActionDigest::new(rule.digest.clone()).map_err(|_| AdminError::Policy {
            detail: format!("impronta di azione {rule:?} non valida"),
        })?;
        if actions.insert(rule.digest, rule.class).is_some() {
            return Err(AdminError::Policy {
                detail: "impronta di azione duplicata".to_owned(),
            });
        }
    }
    Ok(AdminPolicy {
        actions,
        approval_minimum: document.minimums.approval,
        input_minimum: document.minimums.input,
    })
}

/// Serializza la policy in forma canonica, con un solo a capo finale.
pub(super) fn serialize(policy: &AdminPolicy) -> Result<Vec<u8>, AdminError> {
    let document = PolicyDocument {
        schema_version: POLICY_SCHEMA_VERSION,
        actions: policy
            .actions
            .iter()
            .map(|(digest, class)| ActionRule {
                digest: digest.clone(),
                class: *class,
            })
            .collect(),
        minimums: Minimums {
            approval: policy.approval_minimum,
            input: policy.input_minimum,
        },
    };
    let mut bytes = serde_json::to_vec(&document).map_err(|error| AdminError::Policy {
        detail: error.to_string(),
    })?;
    bytes.push(b'\n');
    Ok(bytes)
}
