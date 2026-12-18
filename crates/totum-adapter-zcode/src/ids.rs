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
pub fn is_deceptive(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
                | '\u{00AD}'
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
    let collapsed: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
}

pub fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    if max <= 3 {
        return value.chars().take(max).collect();
    }
    let head: String = value.chars().take(max - 2).collect();
    let tail: String = value
        .chars()
        .rev()
        .take(1)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("{head}…{tail}")
}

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

pub fn sanitize_id(value: &str) -> String {
    let mut out: String = value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | ':' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() {
        out.push('_');
    }
    if out.len() > 128 {
        let digest = hex(&Sha256::digest(value.as_bytes()));
        out = format!("h-{}", &digest[..40]);
    }
    out
}

pub fn request_id(raw: &str) -> String {
    let sanitized = sanitize_id(raw);
    let candidate = format!("zc:{sanitized}");
    if candidate.len() <= 128 {
        candidate
    } else {
        let digest = hex(&Sha256::digest(raw.as_bytes()));
        format!("zc:h-{}", &digest[..60])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_text_are_bounded() {
        assert!(request_id("perm_123").starts_with("zc:"));
        assert!(request_id(&"a".repeat(300)).len() <= 128);
        assert_eq!(short_description("a\u{202E}b\nc", 256), "a b c");
        assert!(short_description(&"x".repeat(500), 256).chars().count() <= 256);
    }
}
