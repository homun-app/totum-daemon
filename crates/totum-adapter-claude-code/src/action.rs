//! L'azione di una richiesta di approvazione come la vede Totum: una
//! descrizione breve e un'impronta, mai l'input dello strumento (M5,
//! minimizzazione TB-15).
//!
//! L'hook ricava entrambe da `tool_name` e `tool_input`, che non lasciano il
//! suo processo, e manda all'adapter soltanto queste; l'adapter le inoltra
//! all'hub con `requestRaised`. Qui ci sono soltanto funzioni pure.
//!
//! La descrizione è ciò che legge chi approva, e deve leggersi per com'è.
//! Si neutralizza in tre passi, in quest'ordine: un carattere che può
//! alterarne la lettura (controlli, controlli bidirezionali, larghezza zero,
//! separatori di riga) diventa uno spazio; ogni sequenza di spazi si riduce
//! a un solo spazio, così un riempimento non allontana la coda del comando;
//! oltre [`MAX_DESCRIPTION_CHARS`] caratteri restano l'inizio e la fine,
//! perché la parte pericolosa di un comando lungo è spesso in coda (gli
//! ultimi due passi: revisione di sicurezza). L'impronta è calcolata sul
//! testo originale e non cambia con nessuno dei tre. Lo stesso insieme di
//! caratteri ingannevoli non è ammesso in una descrizione che arriva
//! all'adapter dal socket degli hook (`ids::is_shown_text`).
//!
//! L'impronta è SHA-256 di `tool_name`, un byte `\n` e il JSON canonico di
//! `tool_input`: niente spazi, chiavi ordinate per byte a ogni livello, escape
//! delle stringhe di `serde_json`. L'ordine delle chiavi si fissa qui e non
//! si demanda all'ordine interno di `serde_json::Value`, che dipende dalle
//! feature compilate: così l'impronta resta la stessa qualunque cosa cambi
//! attorno.

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::ids;

/// Lunghezza massima della descrizione, in caratteri (un testo breve del
/// contratto).
pub(crate) const MAX_DESCRIPTION_CHARS: usize = 256;

/// Oltre il limite, la descrizione mostra i primi [`HEAD_CHARS`] caratteri,
/// `…` e gli ultimi [`TAIL_CHARS`]: inizio e fine di un comando lungo restano
/// visibili entrambi (revisione di sicurezza).
const HEAD_CHARS: usize = 190;
const TAIL_CHARS: usize = 65;

// Inizio, ellissi e fine occupano esattamente il limite.
const _: () = assert!(HEAD_CHARS + 1 + TAIL_CHARS == MAX_DESCRIPTION_CHARS);

/// Strumenti il cui riassunto è un solo campo dell'input, e il campo.
const SUMMARIZED: [(&str, &str); 6] = [
    ("Bash", "command"),
    ("Write", "file_path"),
    ("Edit", "file_path"),
    ("MultiEdit", "file_path"),
    ("Read", "file_path"),
    ("NotebookEdit", "notebook_path"),
];

/// Seconda scelta di `NotebookEdit`, quando `notebook_path` manca.
const NOTEBOOK_FALLBACK_FIELD: &str = "file_path";

/// Descrizione: `<tool_name>: <riassunto>`.
///
/// Il riassunto è `command` per `Bash`, `file_path` per `Write`, `Edit`,
/// `MultiEdit` e `Read`, `notebook_path` (o `file_path`) per `NotebookEdit`;
/// per ogni altro strumento, e quando il campo atteso manca o non è una
/// stringa, il JSON compatto di `tool_input`. Poi la descrizione si
/// neutralizza, in quest'ordine: ogni carattere ingannevole
/// ([`ids::is_deceptive`]: controlli, controlli bidirezionali, larghezza
/// zero, separatori U+2028 e U+2029) diventa uno spazio, così chi approva
/// legge il comando per com'è; ogni sequenza di spazi si riduce a uno;
/// oltre [`MAX_DESCRIPTION_CHARS`] caratteri restano i primi [`HEAD_CHARS`],
/// `…` e gli ultimi [`TAIL_CHARS`]. L'impronta ([`digest`]) è calcolata sul
/// testo originale e non cambia con nessuno di questi passi.
pub(crate) fn describe(tool_name: &str, tool_input: Option<&Value>) -> String {
    let summary = summary(tool_name, tool_input);
    let neutralized = format!("{tool_name}: {summary}").replace(ids::is_deceptive, " ");
    let mut description = collapse_spaces(&neutralized);
    truncate(&mut description);
    description
}

/// Impronta SHA-256, in esadecimale minuscolo, dei byte UTF-8 di `tool_name`,
/// un byte `\n` e il JSON canonico di `tool_input`; `tool_input` assente vale
/// `null`.
pub(crate) fn digest(tool_name: &str, tool_input: Option<&Value>) -> String {
    let canonical = canonical_json(tool_input.unwrap_or(&Value::Null));
    let mut bytes = Vec::with_capacity(tool_name.len() + 1 + canonical.len());
    bytes.extend_from_slice(tool_name.as_bytes());
    bytes.push(b'\n');
    bytes.extend_from_slice(canonical.as_bytes());
    sha256_hex(&bytes)
}

/// JSON canonico di `value`: compatto, con le chiavi degli oggetti ordinate
/// per byte a ogni livello.
pub(crate) fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

/// Il riassunto di `tool_input` per `tool_name`.
fn summary(tool_name: &str, tool_input: Option<&Value>) -> String {
    let input = tool_input.unwrap_or(&Value::Null);
    let text = |key: &str| input.get(key).and_then(Value::as_str);
    let field = SUMMARIZED
        .iter()
        .find(|(tool, _)| *tool == tool_name)
        .and_then(|(_, field)| text(field));
    let field = match tool_name {
        "NotebookEdit" => field.or_else(|| text(NOTEBOOK_FALLBACK_FIELD)),
        _ => field,
    };
    field.map_or_else(|| canonical_json(input), str::to_owned)
}

/// Ogni sequenza di spazi bianchi Unicode (`char::is_whitespace`, compresi
/// U+00A0 e U+3000 e gli spazi venuti dai caratteri ingannevoli) diventa un
/// solo spazio U+0020: un riempimento con spazi non separabili nasconderebbe
/// la coda del comando come quello con spazi comuni. Una sequenza iniziale o
/// finale resta, con il suo spazio: qui non si taglia nulla ai bordi, si
/// avvicina ciò che il riempimento teneva lontano.
fn collapse_spaces(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for character in text.chars() {
        // Uno spazio che ne segue un altro non si scrive; il primo sì,
        // anche quando è il primo o l'ultimo carattere.
        if !character.is_whitespace() {
            shown.push(character);
        } else if !shown.ends_with(' ') {
            shown.push(' ');
        }
    }
    shown
}

/// Oltre il limite, l'inizio e la fine: i primi [`HEAD_CHARS`] caratteri,
/// `…`, gli ultimi [`TAIL_CHARS`]. Si taglia fra un carattere e l'altro,
/// mai dentro uno.
fn truncate(description: &mut String) {
    let count = description.chars().count();
    if count <= MAX_DESCRIPTION_CHARS {
        return;
    }
    let mut shown: String = description.chars().take(HEAD_CHARS).collect();
    shown.push('…');
    shown.extend(description.chars().skip(count - TAIL_CHARS));
    *description = shown;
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
                out.push_str(&Value::String(String::from(*key)).to_string());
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

/// SHA-256 di `bytes`, in esadecimale minuscolo.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let sum = hasher.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(sum.len() * 2);
    for byte in sum.as_slice() {
        out.push(HEX[usize::from(byte >> 4)] as char);
        out.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Valore di riferimento della specifica, sezione «Impronta».
    const REFERENCE: &str = "fef624c22d0aff5a51a7d5e4fa2771016cc2149e8ab40c452409d9ad45f3c1b5";

    fn described(tool: &str, input: Value) -> String {
        describe(tool, Some(&input))
    }

    #[test]
    fn the_digest_matches_the_reference_value() {
        let input = serde_json::json!({
            "command": "printf totum-m5 > effect.txt",
            "description": "Write effect"
        });
        assert_eq!(digest("Bash", Some(&input)), REFERENCE);
        // Un solo campo che cambia cambia l'impronta.
        let other = serde_json::json!({
            "command": "printf other > effect.txt",
            "description": "Write effect"
        });
        assert_eq!(
            digest("Bash", Some(&other)),
            "2fc09152bb5048805e228e8c5aa97a47853aa4d12ce0533f9dc464f477c2a9b5"
        );
    }

    #[test]
    fn sha256_follows_the_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(&[0xf0, 0x9f, 0x92, 0xa9]),
            "34722ef0267ceda14f0e2b756b83e85d6e79e458967895e72b07f87da7c0e275"
        );
    }

    #[test]
    fn the_digest_ignores_the_key_order_and_follows_every_value() {
        // Le chiavi sono in ordine inverso rispetto alla forma canonica.
        let reversed: Value = serde_json::from_str(
            r#"{"description":"Write effect","command":"printf totum-m5 > effect.txt"}"#,
        )
        .expect("json");
        assert_eq!(digest("Bash", Some(&reversed)), REFERENCE);
        let nested: Value =
            serde_json::from_str(r#"{"b":{"z":1,"y":[2,{"k":3,"j":4}]},"a":5}"#).expect("json");
        let same: Value =
            serde_json::from_str(r#"{"a":5,"b":{"y":[2,{"j":4,"k":3}],"z":1}}"#).expect("json");
        assert_eq!(digest("T", Some(&nested)), digest("T", Some(&same)));
        for (label, changed) in [
            (
                "altro valore",
                r#"{"a":6,"b":{"z":1,"y":[2,{"k":3,"j":4}]}}"#,
            ),
            (
                "altra chiave",
                r#"{"a":5,"c":{"z":1,"y":[2,{"k":3,"j":4}]}}"#,
            ),
            (
                "altro ordine interno",
                r#"{"a":5,"b":{"z":1,"y":[{"k":3,"j":4},2]}}"#,
            ),
        ] {
            let changed: Value = serde_json::from_str(changed).expect("json");
            assert_ne!(
                digest("T", Some(&nested)),
                digest("T", Some(&changed)),
                "{label}"
            );
        }
        // Cambia lo strumento, cambia l'impronta.
        assert_ne!(
            digest("Bash", Some(&reversed)),
            digest("Sh", Some(&reversed))
        );
    }

    #[test]
    fn an_absent_tool_input_is_null() {
        let null = Value::Null;
        assert_eq!(digest("Bash", None), digest("Bash", Some(&null)));
        assert_eq!(describe("Bash", None), "Bash: null");
    }

    #[test]
    fn canonical_json_is_compact_and_sorted_at_every_level() {
        let value: Value = serde_json::from_str(
            r#" { "z" : [ { "b" : 1 , "a" : "x\"y\n" } ] , "a" : { "k" : true , "B" : null , "j" : 1.5 , "i" : -7 } } "#,
        )
        .expect("json");
        // `"B"` (0x42) precede `"a"` (0x61) per byte.
        assert_eq!(
            canonical_json(&value),
            r#"{"a":{"B":null,"i":-7,"j":1.5,"k":true},"z":[{"a":"x\"y\n","b":1}]}"#
        );
        assert_eq!(canonical_json(&Value::Null), "null");
        assert_eq!(canonical_json(&serde_json::json!("é⚡")), "\"é⚡\"");
        assert_eq!(canonical_json(&serde_json::json!([])), "[]");
        assert_eq!(canonical_json(&serde_json::json!({})), "{}");
    }

    #[test]
    fn descriptions_follow_the_rules_of_the_specification() {
        assert_eq!(
            described("Bash", serde_json::json!({ "command": "ls -la" })),
            "Bash: ls -la"
        );
        assert_eq!(
            described(
                "Write",
                serde_json::json!({ "file_path": "/tmp/a.txt", "content": "zzz" })
            ),
            "Write: /tmp/a.txt"
        );
        for tool in ["Edit", "MultiEdit", "Read"] {
            assert_eq!(
                described(
                    tool,
                    serde_json::json!({ "file_path": "/b/c.rs", "old": "x" })
                ),
                format!("{tool}: /b/c.rs")
            );
        }
        assert_eq!(
            described(
                "NotebookEdit",
                serde_json::json!({ "notebook_path": "/n.ipynb", "file_path": "/altro" })
            ),
            "NotebookEdit: /n.ipynb"
        );
        assert_eq!(
            described(
                "NotebookEdit",
                serde_json::json!({ "file_path": "/n.ipynb" })
            ),
            "NotebookEdit: /n.ipynb"
        );
        // Strumento senza campo riassunto: JSON compatto dell'input.
        assert_eq!(
            described("Glob", serde_json::json!({ "pattern": "*.rs" })),
            "Glob: {\"pattern\":\"*.rs\"}"
        );
        // Campo atteso che manca o non è una stringa.
        assert_eq!(described("Bash", serde_json::json!({})), "Bash: {}");
        assert_eq!(
            described("Bash", serde_json::json!({ "command": 7 })),
            "Bash: {\"command\":7}"
        );
        assert_eq!(
            described("Read", serde_json::json!("non un oggetto")),
            "Read: \"non un oggetto\""
        );
    }

    #[test]
    fn control_characters_become_spaces() {
        assert_eq!(
            described("Bash", serde_json::json!({ "command": "echo a\nb\tc\r" })),
            "Bash: echo a b c "
        );
        // Più controlli vicini: uno spazio solo.
        assert_eq!(
            described(
                "Bash",
                serde_json::json!({ "command": "a\u{0}\u{7f}\u{85}\u{9f}b" })
            ),
            "Bash: a b"
        );
        // Anche nel nome dello strumento. Un nome con un carattere di controllo
        // non è più uno strumento riassumibile: vale il JSON dell'input.
        assert_eq!(
            describe("B\nash", Some(&serde_json::json!({ "command": "x" }))),
            "B ash: {\"command\":\"x\"}"
        );
        // Ma il nome dello strumento valido con un `tool_input` che porta un
        // carattere di controllo nel comando lo vede sostituito.
        assert_eq!(
            described("Bash", serde_json::json!({ "command": "ec\tho" })),
            "Bash: ec ho"
        );
        // I caratteri che non sono di controllo restano.
        assert_eq!(
            described("Bash", serde_json::json!({ "command": "echo «ciao» €" })),
            "Bash: echo «ciao» €"
        );
    }

    /// I caratteri ingannevoli elencati dalla specifica, uno per uno.
    const DECEPTIVE: &str = concat!(
        "\u{061C}",
        "\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}",
        "\u{2028}\u{2029}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}",
        "\u{2060}\u{2061}\u{2062}\u{2063}\u{2064}",
        "\u{2066}\u{2067}\u{2068}\u{2069}",
        "\u{FEFF}",
    );

    #[test]
    fn deceptive_characters_become_spaces() {
        // Il caso della prova di accettazione `m5_a22`: un comando che si
        // legge diverso da com'è scritto.
        assert_eq!(
            described(
                "Bash",
                serde_json::json!({ "command": "echo \u{202E}abc\u{2066}d\u{200B}e\u{2028}f\u{FEFF}g" })
            ),
            "Bash: echo abc d e f g"
        );
        // Ogni carattere elencato, anche nel nome dello strumento e nel JSON
        // dell'input non riassunto (che `serde_json` non escape).
        for character in DECEPTIVE.chars() {
            let code = format!("a{character}b");
            assert_eq!(
                described("Bash", serde_json::json!({ "command": code })),
                "Bash: a b",
                "U+{:04X}",
                character as u32
            );
            assert_eq!(
                describe(
                    &format!("Ba{character}sh"),
                    Some(&serde_json::json!({ "command": "x" }))
                ),
                "Ba sh: {\"command\":\"x\"}",
                "U+{:04X}",
                character as u32
            );
            assert_eq!(
                described(
                    "Glob",
                    serde_json::json!({ "pattern": format!("a{character}b") })
                ),
                "Glob: {\"pattern\":\"a b\"}",
                "U+{:04X}",
                character as u32
            );
        }
        // I caratteri fuori dall'insieme restano com'erano, salvo gli spazi
        // bianchi (qui U+200A), che diventano uno spazio comune.
        assert_eq!(
            described(
                "Bash",
                serde_json::json!({ "command": "a\u{00AD}b\u{200A}c\u{2065}d\u{FE01}e" })
            ),
            "Bash: a\u{00AD}b c\u{2065}d\u{FE01}e"
        );
        // L'impronta è quella del testo originale: la sostituzione non la
        // avvicina a quella del comando «ripulito».
        let zero_width = serde_json::json!({ "command": "rm\u{200B}-rf /" });
        let plain = serde_json::json!({ "command": "rm -rf /" });
        assert_ne!(
            digest("Bash", Some(&zero_width)),
            digest("Bash", Some(&plain))
        );
        assert_eq!(described("Bash", zero_width.clone()), "Bash: rm -rf /");
        assert_eq!(described("Bash", plain), "Bash: rm -rf /");
        // La sostituzione precede la riduzione degli spazi: una sequenza di
        // caratteri ingannevoli diventa uno spazio solo, invece di riempire
        // la descrizione fino a spingerne fuori il resto.
        let spaces = described(
            "Bash",
            serde_json::json!({ "command": "\u{200B}".repeat(300) }),
        );
        assert_eq!(spaces, "Bash: ");
    }

    #[test]
    fn consecutive_spaces_collapse_into_one() {
        // Il caso della prova di accettazione `m5_a14`: il riempimento non
        // allontana la coda del comando.
        let padded = format!("echo ok{}; rm -rf ~", " ".repeat(300));
        assert_eq!(
            described("Bash", serde_json::json!({ "command": padded })),
            "Bash: echo ok ; rm -rf ~"
        );
        // Ai bordi una sequenza resta, con il suo spazio: qui non si taglia.
        // Quella iniziale si fonde con lo spazio della cornice.
        assert_eq!(
            described("Bash", serde_json::json!({ "command": "  ls  -la  " })),
            "Bash: ls -la "
        );
        // Contano anche gli spazi venuti dai caratteri ingannevoli, di
        // controllo o no.
        assert_eq!(
            described("Bash", serde_json::json!({ "command": "a \u{200B}\t b" })),
            "Bash: a b"
        );
        // Anche gli spazi non separabili e quelli ideografici.
        assert_eq!(
            described(
                "Bash",
                serde_json::json!({ "command": "a\u{00A0}\u{00A0}\u{3000}b" })
            ),
            "Bash: a b"
        );
    }

    #[test]
    fn long_descriptions_show_the_head_and_the_tail() {
        // Il caso della prova di accettazione `m5_a14`: 190 caratteri, `…`,
        // 65 caratteri.
        let long = described(
            "Bash",
            serde_json::json!({ "command": format!("{}{}", "a".repeat(200), "b".repeat(200)) }),
        );
        assert_eq!(
            long,
            format!("Bash: {}…{}", "a".repeat(184), "b".repeat(65))
        );
        assert_eq!(long.chars().count(), MAX_DESCRIPTION_CHARS);
        // L'ellissi è una sola e sta al posto della parte omessa.
        assert_eq!(long.matches('…').count(), 1);

        // Ai due lati del limite: fino a 256 caratteri la descrizione resta
        // intera, dal 257 mostra inizio e fine, e mai supera 256.
        let frame = "Bash: ".len();
        for length in (MAX_DESCRIPTION_CHARS - frame - 1)..=(MAX_DESCRIPTION_CHARS - frame + 2) {
            let command = "z".repeat(length);
            let description = described("Bash", serde_json::json!({ "command": &command }));
            assert!(
                description.chars().count() <= MAX_DESCRIPTION_CHARS,
                "{length}"
            );
            if length + frame <= MAX_DESCRIPTION_CHARS {
                assert_eq!(description, format!("Bash: {command}"));
            } else {
                assert_eq!(
                    description,
                    format!("Bash: {}…{}", "z".repeat(184), "z".repeat(65)),
                    "{length}"
                );
            }
        }

        // Si taglia fra caratteri, mai fra byte: l'input non riassunto è il
        // JSON di una stringa, virgolette comprese.
        let wide = described("T", serde_json::json!("€".repeat(300)));
        assert_eq!(
            wide,
            format!("T: \"{}…{}\"", "€".repeat(186), "€".repeat(64))
        );
        assert_eq!(wide.chars().count(), MAX_DESCRIPTION_CHARS);
    }
}
