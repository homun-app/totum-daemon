use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::ids::{hex, neutralize, short_description};

/// Descrizione breve e redatta di un'azione: solo il nome dello strumento e il
/// comando o percorso, mai il contenuto di una conversazione.
pub fn describe_tool(tool_name: &str, input: &Value) -> String {
    let detail = input
        .get("command")
        .and_then(Value::as_str)
        .or_else(|| input.get("file_path").and_then(Value::as_str))
        .or_else(|| input.get("path").and_then(Value::as_str))
        .or_else(|| input.get("description").and_then(Value::as_str))
        .or_else(|| input.get("query").and_then(Value::as_str))
        .unwrap_or("");
    let detail = neutralize(detail);
    let name = neutralize(tool_name);
    let description = if detail.is_empty() {
        name
    } else {
        format!("{name}: {detail}")
    };
    short_description(&description, 256)
}

pub fn action_digest(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    hex(&hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn describes_without_long_payloads() {
        let description = describe_tool("Bash", &json!({"command": "echo hi\u{202E}"}));
        assert_eq!(description, "Bash: echo hi");
        let digest = action_digest(&["ZCode", "perm", "Bash"]);
        assert_eq!(digest.len(), 64);
    }
}
