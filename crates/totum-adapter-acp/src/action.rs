//! Descrizione, classe di rischio e impronta di una richiesta di permesso
//! ACP, come funzioni pure.
//!
//! Chi approva deve capire cosa approva, come con gli adapter di ZCode e di
//! Claude Code: la descrizione è il titolo neutro della categoria dello
//! strumento (`toolCall.kind`), poi il `title` che l'agente ha dato alla
//! chiamata, neutralizzato. Il `title` è l'unico testo dell'agente che arriva
//! a Totum: `rawInput`, `rawOutput`, `content` e `locations` — dove stanno
//! percorsi, comandi e contenuti — non sono nemmeno campi del `ToolCall`
//! letto dall'adapter. L'impronta invece deve legare la decisione a quella
//! precisa azione, quindi si calcola sui campi canonici del `toolCall`
//! ricevuto — JSON compatto, chiavi ordinate per byte a ogni livello — ed è
//! un digest: da lei non si risale al contenuto.
//!
//! La classe di rischio riportata è `high` per `execute`, `delete`, `move`,
//! `edit` e `fetch`; per ogni altra categoria è assente e la policy dell'hub
//! decide (AD-019).

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::acp::ToolKind;
use crate::ids::{self, hex, truncate_chars};

/// Titolo neutro di una categoria di strumento.
pub fn neutral_title(kind: Option<ToolKind>) -> &'static str {
    match kind {
        Some(ToolKind::Read) => "Lettura di file o dati",
        Some(ToolKind::Edit) => "Modifica di file o di contenuto",
        Some(ToolKind::Delete) => "Eliminazione di file o di dati",
        Some(ToolKind::Move) => "Spostamento o rinomina di file",
        Some(ToolKind::Search) => "Ricerca di informazioni",
        Some(ToolKind::Execute) => "Esecuzione di un comando o di codice",
        Some(ToolKind::Think) => "Ragionamento o pianificazione dell'agente",
        Some(ToolKind::Fetch) => "Recupero di dati esterni",
        Some(ToolKind::SwitchMode) => "Cambio della modalità della sessione",
        Some(ToolKind::Other) | None => "Azione di uno strumento",
    }
}

/// Descrizione mostrata a chi approva: il titolo neutro della categoria, poi
/// `: ` e il `title` della chiamata dell'agente neutralizzato — i caratteri
/// ingannevoli, di controllo e bidirezionali diventano spazi e gli spazi
/// bianchi si comprimono in uno —, il tutto entro 256 caratteri, il limite di
/// un'etichetta breve del contratto. Oltre, restano i primi 190 caratteri,
/// `…` e gli ultimi 65, come nell'adapter di Claude Code: la parte che conta
/// di un comando lungo è spesso in coda e chi approva deve vederla. Se
/// `title` manca, è vuoto o resta vuoto dopo la neutralizzazione, la
/// descrizione è il solo titolo neutro.
pub fn describe(kind: Option<ToolKind>, title: Option<&str>) -> String {
    let neutral = neutral_title(kind);
    let title = title.map(ids::neutralize).unwrap_or_default();
    let description = if title.is_empty() {
        neutral.to_string()
    } else {
        format!("{neutral}: {title}")
    };
    truncate_chars(&description, 256)
}

/// Classe di rischio riportata per la categoria dello strumento.
pub fn reported_risk(kind: Option<ToolKind>) -> Option<totum_contract::surface_b::RiskClass> {
    use totum_contract::surface_b::RiskClass;
    matches!(
        kind,
        Some(
            ToolKind::Execute
                | ToolKind::Delete
                | ToolKind::Move
                | ToolKind::Edit
                | ToolKind::Fetch
        )
    )
    .then_some(RiskClass::High)
}

/// JSON canonico di `value`: compatto, con le chiavi degli oggetti ordinate
/// per byte a ogni livello.
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

/// Scrive `value` in forma canonica.
fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(fields) => {
            let mut keys: Vec<&str> = fields.keys().map(String::as_str).collect();
            keys.sort_unstable();
            out.push('{');
            for (index, key) in keys.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                // L'escape delle stringhe è quello di `serde_json`.
                out.push_str(&Value::String((*key).to_owned()).to_string());
                out.push(':');
                write_canonical(&fields[*key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        // Stringhe, numeri, booleani e `null` nella forma compatta di
        // `serde_json`.
        scalar => out.push_str(&scalar.to_string()),
    }
}

/// SHA-256 di parti separate dalla propria lunghezza, in esadecimale minuscolo:
/// un confine fra le parti non si può spostare cambiando il contenuto.
pub fn action_digest(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    hex(&hasher.finalize())
}

/// Impronta di una richiesta di permesso: sessione dell'agente e campi
/// canonici del `toolCall` ricevuto.
pub fn permission_digest(session_id: &str, tool_call: &Value) -> String {
    action_digest(&["acp", "permission", session_id, &canonical_json(tool_call)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp::{RequestPermissionParams, ToolCall};
    use serde_json::json;
    use totum_contract::surface_b::RiskClass;

    /// Ciò che il contratto esige da un'etichetta breve — non vuota, entro
    /// 256 caratteri, senza controlli — più ciò che la neutralizzazione deve
    /// aver tolto: nessun carattere ingannevole, una riga sola.
    fn assert_shown(description: &str) {
        assert!(!description.is_empty());
        assert!(description.chars().count() <= 256, "{description}");
        assert!(
            !description.chars().any(ids::is_deceptive),
            "{description:?}"
        );
        assert_eq!(description.lines().count(), 1, "{description:?}");
    }

    #[test]
    fn the_description_names_the_category_and_then_the_tool_title() {
        // La categoria, poi il titolo che l'agente ha dato alla chiamata.
        assert_eq!(
            describe(Some(ToolKind::Execute), Some("shell: rm -rf /tmp/build")),
            "Esecuzione di un comando o di codice: shell: rm -rf /tmp/build"
        );
        assert_eq!(
            describe(Some(ToolKind::Edit), Some("Modifica di src/main.rs")),
            "Modifica di file o di contenuto: Modifica di src/main.rs"
        );
        // Senza titolo, o con un titolo che resta vuoto, il solo titolo neutro.
        for title in [
            None,
            Some(""),
            Some(" \t\n "),
            Some("\u{200B}\u{202E}\u{FEFF}"),
        ] {
            assert_eq!(
                describe(Some(ToolKind::Read), title),
                "Lettura di file o dati",
                "{title:?}"
            );
            assert_eq!(describe(None, title), "Azione di uno strumento");
            assert_eq!(
                describe(Some(ToolKind::Other), title),
                "Azione di uno strumento"
            );
        }
        // Ogni categoria apre la descrizione con il proprio titolo neutro.
        for kind in [
            ToolKind::Read,
            ToolKind::Edit,
            ToolKind::Delete,
            ToolKind::Move,
            ToolKind::Search,
            ToolKind::Execute,
            ToolKind::Think,
            ToolKind::Fetch,
            ToolKind::SwitchMode,
            ToolKind::Other,
        ] {
            let description = describe(Some(kind), Some("fai questo"));
            assert_eq!(
                description,
                format!("{}: fai questo", neutral_title(Some(kind)))
            );
            assert_shown(&description);
        }
        assert_shown(&describe(None, Some("fai questo")));
    }

    #[test]
    fn a_deceptive_title_is_neutralized() {
        // Controlli bidirezionali — anche U+061C, che `is_control` non riconosce
        // —, larghezza zero, segni deboli e controlli di riga: chi approva
        // legge il titolo per come è scritto, su una riga sola.
        let title = "\u{202E}rm\u{202C} \u{200B} -rf\u{061C}\u{2066} /tmp/build\u{2069}\n\u{0007}ok\u{00AD} \u{FEFF}\u{200F}";
        let description = describe(Some(ToolKind::Execute), Some(title));
        assert_eq!(
            description,
            "Esecuzione di un comando o di codice: rm -rf /tmp/build ok"
        );
        assert_shown(&description);

        // Ogni carattere ingannevole o di controllo diventa uno spazio.
        let mut deceptive: Vec<char> = ('\u{0000}'..='\u{001F}').collect();
        deceptive.extend('\u{007F}'..='\u{009F}');
        for range in [
            '\u{00AD}'..='\u{00AD}',
            '\u{061C}'..='\u{061C}',
            '\u{200B}'..='\u{200F}',
            '\u{2028}'..='\u{202E}',
            '\u{2060}'..='\u{2064}',
            '\u{2066}'..='\u{2069}',
            '\u{FEFF}'..='\u{FEFF}',
        ] {
            deceptive.extend(range);
        }
        for ch in deceptive {
            let title = format!("leggi{ch}questo");
            assert_eq!(
                describe(Some(ToolKind::Read), Some(&title)),
                "Lettura di file o dati: leggi questo",
                "U+{:04X}",
                u32::from(ch)
            );
        }
        // Gli spazi bianchi Unicode fuori dall'insieme non sono controlli, ma
        // si comprimono come gli altri.
        for ch in ['\u{00A0}', '\u{2003}', '\u{3000}'] {
            let title = format!("leggi{ch}questo");
            assert_eq!(
                describe(Some(ToolKind::Read), Some(&title)),
                "Lettura di file o dati: leggi questo",
                "U+{:04X}",
                u32::from(ch)
            );
        }
        // Un titolo di soli caratteri ingannevoli è un titolo vuoto.
        assert_eq!(
            describe(Some(ToolKind::Read), Some("\u{202E}\u{200B}\u{0007}\n")),
            "Lettura di file o dati"
        );
    }

    #[test]
    fn a_long_title_is_cut_with_the_category_intact() {
        // Il titolo neutro conta nella lunghezza: con 218 caratteri di titolo
        // la descrizione è esattamente di 256 e non si tocca.
        let execute = "Esecuzione di un comando o di codice: ";
        let room = 256 - execute.chars().count();
        let fits = "y".repeat(room);
        let description = describe(Some(ToolKind::Execute), Some(&fits));
        assert_eq!(description.chars().count(), 256);
        assert_eq!(description, format!("{execute}{fits}"));

        // Col 219 si tronca: i primi 190 caratteri — la categoria intera e
        // l'inizio del titolo —, un'ellisse e gli ultimi 65, come nell'adapter
        // di Claude Code.
        let over = format!("{fits}y");
        let description = describe(Some(ToolKind::Execute), Some(&over));
        let head: String = over.chars().take(190 - execute.chars().count()).collect();
        assert_eq!(description, format!("{execute}{head}…{}", "y".repeat(65)));
        assert_shown(&description);

        // Un titolo molto lungo, un comando di cui la parte pericolosa sta in
        // coda: la categoria resta leggibile in testa e la coda mostra gli
        // ultimi 65 caratteri, non uno solo.
        let tail = "; rm -rf /tmp/build";
        let title = format!("Run shell command: {}{tail}", "x".repeat(300));
        let description = describe(Some(ToolKind::Execute), Some(&title));
        assert_eq!(
            description,
            format!(
                "{execute}Run shell command: {}…{}{tail}",
                "x".repeat(190 - execute.chars().count() - "Run shell command: ".chars().count()),
                "x".repeat(65 - tail.chars().count()),
            )
        );
        assert_shown(&description);

        // Un titolo lungo per soli spazi si comprime e non si tronca.
        let padded = format!("Run{}done", " ".repeat(600));
        assert_eq!(
            describe(Some(ToolKind::Execute), Some(&padded)),
            "Esecuzione di un comando o di codice: Run done"
        );

        // Si taglia fra un carattere e l'altro, mai dentro uno.
        let description = describe(Some(ToolKind::Execute), Some(&"⚡".repeat(300)));
        assert_eq!(
            description,
            format!(
                "{execute}{}…{}",
                "⚡".repeat(190 - execute.chars().count()),
                "⚡".repeat(65)
            )
        );
        assert_shown(&description);
    }

    #[test]
    fn only_the_title_of_a_tool_call_reaches_the_description() {
        let params: RequestPermissionParams = serde_json::from_value(json!({
            "sessionId": "s",
            "toolCall": {
                "toolCallId": "t",
                "kind": "edit",
                "title": "Modifica\u{202E} di src/main.rs",
                "status": "pending",
                "rawInput": {"command": "rm -rf /SECRET-CMD"},
                "content": [{"type": "content", "content": {"type": "text", "text": "CONTENT-SECRET"}}],
                "locations": [{"path": "/tmp/LOCATION-SECRET"}]
            },
            "options": [{"optionId": "a", "name": "NAME-SECRET", "kind": "allow_once"}]
        }))
        .expect("permesso leggibile");
        let call: ToolCall =
            serde_json::from_value(params.tool_call.clone()).expect("chiamata leggibile");
        let description = describe(call.kind, call.title.as_deref());
        assert_eq!(
            description,
            "Modifica di file o di contenuto: Modifica di src/main.rs"
        );
        for secret in [
            "SECRET-CMD",
            "CONTENT-SECRET",
            "LOCATION-SECRET",
            "NAME-SECRET",
        ] {
            assert!(!description.contains(secret), "{secret}");
        }
        // Ciò che non si mostra entra comunque nell'impronta.
        let digest = permission_digest("s", &params.tool_call);
        let mut other_command = params.tool_call.clone();
        other_command["rawInput"]["command"] = json!("ls");
        assert_ne!(permission_digest("s", &other_command), digest);
        let mut other_location = params.tool_call.clone();
        other_location["locations"][0]["path"] = json!("/etc/hosts");
        assert_ne!(permission_digest("s", &other_location), digest);
    }

    #[test]
    fn only_mutating_and_outgoing_kinds_report_high() {
        for kind in [
            ToolKind::Execute,
            ToolKind::Delete,
            ToolKind::Move,
            ToolKind::Edit,
            ToolKind::Fetch,
        ] {
            assert_eq!(reported_risk(Some(kind)), Some(RiskClass::High));
        }
        for kind in [
            ToolKind::Read,
            ToolKind::Search,
            ToolKind::Think,
            ToolKind::SwitchMode,
            ToolKind::Other,
        ] {
            assert_eq!(reported_risk(Some(kind)), None);
        }
        assert_eq!(reported_risk(None), None);
    }

    #[test]
    fn the_digest_is_canonical_and_follows_every_field() {
        let call = json!({"toolCallId": "t", "kind": "execute", "title": "rm -rf /tmp/x", "status": "pending", "rawInput": {"command": "rm -rf /tmp/x", "cwd": "/w"}});
        let digest = permission_digest("s", &call);
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|byte| byte.is_ascii_hexdigit()));

        // L'ordine delle chiavi, a ogni livello, non cambia l'impronta.
        let reordered: Value = serde_json::from_str(
            r#"{"rawInput":{"cwd":"/w","command":"rm -rf /tmp/x"},"status":"pending","title":"rm -rf /tmp/x","kind":"execute","toolCallId":"t"}"#,
        )
        .expect("json");
        assert_eq!(permission_digest("s", &reordered), digest);

        // Un campo che cambia la cambia; cambia anche la sessione.
        let other_title = json!({"toolCallId": "t", "kind": "execute", "title": "ls", "status": "pending", "rawInput": {"command": "rm -rf /tmp/x", "cwd": "/w"}});
        assert_ne!(permission_digest("s", &other_title), digest);
        let other_command = json!({"toolCallId": "t", "kind": "execute", "title": "rm -rf /tmp/x", "status": "pending", "rawInput": {"command": "ls", "cwd": "/w"}});
        assert_ne!(permission_digest("s", &other_command), digest);
        assert_ne!(permission_digest("other", &call), digest);
    }

    #[test]
    fn canonical_json_is_compact_and_sorted_at_every_level() {
        let value: Value = serde_json::from_str(
            r#" { "z" : [ { "b" : 1 , "a" : "x\"y\n" } ] , "a" : { "k" : true , "B" : null , "j" : 1.5 , "i" : -7 } } "#,
        )
        .expect("json");
        assert_eq!(
            canonical_json(&value),
            r#"{"a":{"B":null,"i":-7,"j":1.5,"k":true},"z":[{"a":"x\"y\n","b":1}]}"#
        );
        assert_eq!(canonical_json(&Value::Null), "null");
        assert_eq!(canonical_json(&json!("é⚡")), "\"é⚡\"");
        assert_eq!(canonical_json(&json!([])), "[]");
        assert_eq!(canonical_json(&json!({})), "{}");
    }

    #[test]
    fn digest_parts_are_prefixed_with_their_big_endian_length() {
        assert_eq!(action_digest(&["ab", "c"]), action_digest(&["ab", "c"]));
        assert_ne!(action_digest(&["ab", "c"]), action_digest(&["a", "bc"]));
        // I byte offerti all'hasher sono la lunghezza in big-endian a 8 byte e
        // poi la parte, per ciascuna parte.
        let mut expected = Sha256::new();
        expected.update(0u64.to_be_bytes());
        expected.update(b"");
        expected.update(3u64.to_be_bytes());
        expected.update(b"abc");
        assert_eq!(action_digest(&["", "abc"]), hex(&expected.finalize()));
    }
}
