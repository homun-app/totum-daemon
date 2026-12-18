use std::path::Path;

use sha2::{Digest, Sha256};

pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Vero per i caratteri che possono ingannare la lettura: controlli, bidi,
/// zero-width e separatori di riga.
///
/// È l'unione degli insiemi degli adapter di ZCode e di Claude Code. A
/// quello di ZCode aggiunge U+061C — un controllo bidirezionale che altrimenti
/// arriverebbe a chi approva — e i separatori U+2028 e U+2029, che la
/// compressione degli spazi toglierebbe comunque.
pub fn is_deceptive(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

pub fn neutralize(value: &str) -> String {
    let mut cleaned = String::with_capacity(value.len());
    for ch in value.chars() {
        if is_deceptive(ch) || ch == '\n' || ch == '\r' || ch == '\t' {
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
    }
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Oltre `max` caratteri restano l'inizio, `…` e la fine del testo: la coda
/// è un quarto del budget più un carattere, 65 su 256 come l'adapter di Claude
/// Code, perché la parte che conta di un comando lungo è spesso in coda e chi
/// approva deve vederla. Si taglia fra un carattere e l'altro, mai dentro uno.
/// Con un budget troppo piccolo per testa, ellisse e coda restano i primi
/// caratteri.
pub fn truncate_chars(value: &str, max: usize) -> String {
    let count = value.chars().count();
    if count <= max {
        return value.to_string();
    }
    if max < 3 {
        return value.chars().take(max).collect();
    }
    let (head_chars, tail_chars) = head_and_tail(max);
    let mut shown: String = value.chars().take(head_chars).collect();
    shown.push('…');
    shown.extend(value.chars().skip(count - tail_chars));
    shown
}

/// Quanto resta dell'inizio e della fine oltre `max` caratteri: testa,
/// un'ellisse e una coda di un quarto del budget più un carattere.
const fn head_and_tail(max: usize) -> (usize, usize) {
    let tail_chars = max / 4 + 1;
    (max - 1 - tail_chars, tail_chars)
}

// Alla lunghezza di una descrizione di permesso, un testo breve del
// contratto, testa e coda sono quelle dell'adapter di Claude Code.
const _: () = {
    let (head_chars, tail_chars) = head_and_tail(256);
    assert!(head_chars == 190 && tail_chars == 65);
};

pub fn short_description(value: &str, max: usize) -> String {
    let cleaned = neutralize(value);
    let cleaned = if cleaned.is_empty() {
        "Azione richiesta".to_string()
    } else {
        cleaned
    };
    truncate_chars(&cleaned, max.min(256))
}

pub fn fnv16(value: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

/// Caratteri ammessi in un identificativo del contratto.
fn is_id_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-')
}

/// Parte opaca di un identificativo di Totum derivata da un identificativo
/// dell'agente, che può contenere qualunque carattere: se rispetta già il
/// formato del contratto resta com'è, altrimenti entra l'impronta SHA-256.
pub fn opaque_part(raw: &str, max_bytes: usize) -> String {
    if !raw.is_empty() && raw.len() <= max_bytes && raw.bytes().all(is_id_byte) {
        raw.to_string()
    } else {
        format!("h-{}", &hex(&Sha256::digest(raw.as_bytes()))[..60])
    }
}

/// Identificativo Totum di una sessione dell'agente, stabile fra un avvio e
/// l'altro dell'adapter.
pub fn session_ref(agent_id: &str) -> String {
    format!("acp:{}", opaque_part(agent_id, 124))
}

/// Riferimento alla conversazione persistita nell'agente.
pub fn conversation_ref(agent_id: &str) -> String {
    format!("acp.c.{}", opaque_part(agent_id, 122))
}

/// Riferimento all'esecuzione viva: cambia a ogni processo dell'adapter, come
/// per gli altri adapter.
pub fn execution_ref(agent_id: &str) -> String {
    format!("acp.e.{}.{}", std::process::id(), opaque_part(agent_id, 96))
}

/// Identificativo di una richiesta del runtime: un contatore del processo, con
/// il pid, così non si ripete fra una generazione e l'altra dell'adapter.
pub fn request_ref(counter: u64) -> String {
    format!("acp.r.{}.{}", std::process::id(), counter)
}

/// Etichetta di versione accettata dal contratto: soltanto
/// `[A-Za-z0-9.+-_]`, al più 64 caratteri; senza una versione nota vale
/// `unknown`.
pub fn version_label(raw: Option<&str>) -> String {
    let cleaned: String = raw
        .unwrap_or_default()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '+' | '-' | '_'))
        .collect();
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned.chars().take(64).collect()
    }
}

/// Etichetta del progetto: il nome dell'ultima componente del percorso,
/// neutralizzata e mai vuota.
pub fn project_label(cwd: &Path) -> String {
    let name = cwd
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let neutral = neutralize(&name);
    let neutral = neutral.trim();
    if neutral.is_empty() {
        "progetto".to_string()
    } else {
        truncate_chars(neutral, 120)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_bounded_and_neutral() {
        assert_eq!(short_description("a\u{202E}b\nc", 256), "a b c");
        // U+061C è un controllo bidirezionale: non `is_control`, ma ingannevole.
        assert!(!'\u{061C}'.is_control());
        assert_eq!(short_description("a\u{061C}b", 256), "a b");
        assert!(short_description(&"x".repeat(500), 256).chars().count() <= 256);
        assert_eq!(short_description("\u{200B}", 256), "Azione richiesta");
    }

    #[test]
    fn a_long_text_keeps_its_head_and_a_tail_that_shows_how_it_ends() {
        // Entro il limite il testo resta intero; oltre, restano i primi 190
        // caratteri, un'ellisse e gli ultimi 65, come nell'adapter di Claude
        // Code: la fine di un comando lungo si vede.
        let fits = "y".repeat(256);
        assert_eq!(truncate_chars(&fits, 256), fits);
        // Un comando lungo, di cui la parte pericolosa sta in coda.
        let command = "rm -rf /tmp/build";
        let long = format!("{}{}{command}", "a".repeat(240), "b".repeat(20));
        assert_eq!(long.chars().count(), 277);
        assert_eq!(
            truncate_chars(&long, 256),
            format!(
                "{}…{}{}{command}",
                "a".repeat(190),
                "a".repeat(28),
                "b".repeat(20)
            )
        );
        let cut = truncate_chars(&long, 256);
        assert_eq!(cut.chars().count(), 256);
        assert_eq!(cut.matches('…').count(), 1);
        assert_eq!(
            short_description(&long, 300),
            truncate_chars(&long, 256),
            "oltre 256 il limite è quello del contratto"
        );
        // La coda segue il budget: 88, un'ellisse e 31 su 120.
        let label = truncate_chars(&"n".repeat(200), 120);
        assert_eq!(label, format!("{}…{}", "n".repeat(88), "n".repeat(31)));
        assert_eq!(label.chars().count(), 120);
        // Si taglia fra un carattere e l'altro, mai dentro uno.
        let wide = truncate_chars(&"⚡".repeat(300), 256);
        assert_eq!(wide, format!("{}…{}", "⚡".repeat(190), "⚡".repeat(65)));
        assert_eq!(wide.chars().count(), 256);
        // Un budget minimo, dove testa, ellisse e coda non entrano.
        for max in 0..3 {
            assert_eq!(truncate_chars(&long, max), "a".repeat(max), "{max}");
        }
        assert_eq!(truncate_chars(&long, 3), "a…d");
        assert_eq!(truncate_chars(&long, 4), "a…ld");
    }

    #[test]
    fn references_stay_inside_the_contract_format() {
        for raw in [
            "s-alpha".to_string(),
            "a/b c".to_string(),
            "é".to_string(),
            "x".repeat(300),
            String::new(),
        ] {
            for value in [
                session_ref(&raw),
                conversation_ref(&raw),
                execution_ref(&raw),
            ] {
                assert!(!value.is_empty() && value.len() <= 128, "{value}");
                assert!(value.bytes().all(is_id_byte), "{value}");
            }
        }
        assert_eq!(session_ref("s-alpha"), "acp:s-alpha");
        // Un identificativo fuori formato entra come impronta e resta lo stesso.
        assert_eq!(session_ref("a/b"), session_ref("a/b"));
        assert_ne!(session_ref("a/b"), session_ref("a_b"));
        assert_eq!(conversation_ref("a/b").len(), 6 + 62);
        assert_eq!(request_ref(7), format!("acp.r.{}.7", std::process::id()));
    }

    #[test]
    fn version_labels_and_project_labels_are_valid() {
        assert_eq!(version_label(None), "unknown");
        assert_eq!(version_label(Some("")), "unknown");
        assert_eq!(
            version_label(Some("0.8.1-nightly+abc.123")),
            "0.8.1-nightly+abc.123"
        );
        assert_eq!(version_label(Some("v1 beta (debug)")), "v1betadebug");
        assert_eq!(version_label(Some("é")), "unknown");
        assert_eq!(version_label(Some(&"9".repeat(100))).len(), 64);

        assert_eq!(project_label(Path::new("/tmp/work")), "work");
        assert_eq!(project_label(Path::new("/tmp/work/")), "work");
        assert_eq!(project_label(Path::new("/")), "progetto");
        assert_eq!(project_label(Path::new("/tmp/a\u{202E}b")), "a b");
        assert_eq!(project_label(Path::new("/tmp/\u{200B}")), "progetto");
        assert_eq!(project_label(Path::new("/tmp/a\nb")), "a b");
    }
}
