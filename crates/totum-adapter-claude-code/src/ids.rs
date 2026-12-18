//! Identità Totum di una voce di Claude Code (Q28).
//!
//! Una voce di `claude agents --json` è un'esecuzione viva. `sessionId` di
//! Totum porta la conversazione di Claude Code, il PID e l'istante di avvio,
//! così un PID riusato non si confonde con un processo nuovo e due esecuzioni
//! della stessa conversazione restano due sessioni con lo stesso
//! `conversationId`. Ogni identificatore rispetta le regole del contratto:
//! per questo una voce il cui `sessionId` di Claude Code non è un UUID in forma
//! canonica minuscola si scarta.
//!
//! Le stesse regole del contratto, qui ripetute perché il contratto non le
//! espone, valgono per i testi brevi e per l'impronta dell'azione (M5):
//! [`is_short_text`] e [`is_sha256_hex`]. A un testo che chi approva legge
//! dal runtime, la descrizione di un'azione, si aggiunge il criterio dei
//! caratteri ingannevoli ([`is_deceptive`], [`is_shown_text`]): deve
//! leggersi per com'è.

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use totum_contract::ids::{ConversationId, ExecutionId, ProjectId, SessionId};
use totum_contract::limits::MAX_SHORT_TEXT_CHARS;
use totum_contract::limits::MAX_VERSION_LABEL_BYTES;

/// Identificatori fissi del prodotto, della superficie tecnica e del runtime.
pub(crate) const PRODUCT_ID: &str = "claude-code";
pub(crate) const TECHNICAL_SURFACE_ID: &str = "cli";
pub(crate) const RUNTIME_ID: &str = "claude-code.local";

/// Prefisso dell'identificatore di sessione e di progetto.
const SESSION_PREFIX: &str = "cc";
const PROJECT_PREFIX: &str = "cc.p.";

/// Cifre esadecimali dell'impronta di progetto.
const FINGERPRINT_HEX_CHARS: usize = 16;

/// Cifre esadecimali di un'impronta SHA-256.
const SHA256_HEX_CHARS: usize = 64;

/// Base e moltiplicatore di FNV-1a a 64 bit.
const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Etichetta del runtime quando la versione non è leggibile.
pub(crate) const UNKNOWN_VERSION: &str = "unknown";

/// Vero se `value` è un UUID in forma canonica minuscola (8-4-4-4-12).
pub(crate) fn is_canonical_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
        })
}

/// Vero se `character` può alterare ciò che legge chi approva (specifica di
/// M5, «Descrizione»): i caratteri di controllo (Unicode `Cc`, compresi
/// `\n`, `\r`, `\t`), i controlli bidirezionali (U+061C, U+200E, U+200F,
/// U+202A–U+202E, U+2066–U+2069), i caratteri a larghezza zero
/// (U+200B–U+200D, U+2060–U+2064, U+FEFF) e i separatori U+2028 e U+2029.
///
/// È l'insieme esatto della specifica, né più né meno: ogni altro carattere
/// resta com'è. Nella descrizione di un'azione diventano spazi
/// (`action::describe`), e una descrizione che attraversa il socket degli
/// hook non li può contenere ([`is_shown_text`]).
pub(crate) fn is_deceptive(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

/// Vero se `value` è un testo breve valido per il contratto: non vuoto, al
/// più [`MAX_SHORT_TEXT_CHARS`] caratteri e senza caratteri di controllo.
///
/// È la regola che il contratto applica a `action.description` e al `reason`
/// di un rifiuto: una cornice che porta un testo diverso si scarta, così un
/// messaggio dell'adapter non fallisce mai la codifica.
pub(crate) fn is_short_text(value: &str) -> bool {
    !value.is_empty()
        && value.chars().count() <= MAX_SHORT_TEXT_CHARS
        && !value.chars().any(char::is_control)
}

/// Vero se `value` è un testo che si può mostrare a chi approva senza
/// ingannarlo: un testo breve del contratto ([`is_short_text`]) senza
/// caratteri ingannevoli ([`is_deceptive`]).
///
/// È la regola per una descrizione che arriva dal runtime (M5): l'hook la
/// neutralizza, e l'adapter scarta la cornice che ne portasse una diversa,
/// così l'hub non riceve mai un testo che si presenta diverso da com'è. Non
/// si applica al `message` di un rifiuto, che è il `reason` scritto da chi
/// approva e segue la sola regola del contratto.
pub(crate) fn is_shown_text(value: &str) -> bool {
    is_short_text(value) && !value.chars().any(is_deceptive)
}

/// Vero se `value` è un'impronta SHA-256 in esadecimale minuscolo.
pub(crate) fn is_sha256_hex(value: &str) -> bool {
    value.len() == SHA256_HEX_CHARS
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// `cc:<sessionId>:<pid>:<startedAt>`.
pub(crate) fn session_id(cc_session_id: &str, pid: u32, started_at: u64) -> Option<SessionId> {
    if !is_canonical_uuid(cc_session_id) || pid == 0 {
        return None;
    }
    SessionId::new(format!(
        "{SESSION_PREFIX}:{cc_session_id}:{pid}:{started_at}"
    ))
    .ok()
}

/// `<pid>:<startedAt>`.
pub(crate) fn execution_id(pid: u32, started_at: u64) -> Option<ExecutionId> {
    if pid == 0 {
        return None;
    }
    ExecutionId::new(format!("{pid}:{started_at}")).ok()
}

/// `conversationId` è il `sessionId` di Claude Code.
pub(crate) fn conversation_id(cc_session_id: &str) -> Option<ConversationId> {
    if !is_canonical_uuid(cc_session_id) {
        return None;
    }
    ConversationId::new(cc_session_id).ok()
}

/// `cc.p.` seguito da 16 cifre esadecimali di FNV-1a a 64 bit del `cwd`
/// canonico (i byte del percorso, non la sua forma testuale).
pub(crate) fn project_id(canonical_cwd: &Path) -> Option<ProjectId> {
    let bytes = canonical_cwd.as_os_str().as_bytes();
    if bytes.is_empty() {
        return None;
    }
    ProjectId::new(format!(
        "{PROJECT_PREFIX}{:0width$x}",
        fingerprint(bytes),
        width = FINGERPRINT_HEX_CHARS
    ))
    .ok()
}

/// Ultimo componente del `cwd`, se è un'etichetta valida per il contratto.
pub(crate) fn project_label(canonical_cwd: &Path) -> Option<String> {
    let name = canonical_cwd.file_name()?.to_str()?;
    let valid = !name.is_empty()
        && name.chars().count() <= MAX_SHORT_TEXT_CHARS
        && !name.chars().any(char::is_control);
    valid.then(|| name.to_owned())
}

/// Versione del runtime: il primo campo dell'uscita di `claude --version`, se
/// è un'etichetta valida per il contratto.
pub(crate) fn version_label(first_field: &str) -> Option<String> {
    let valid = !first_field.is_empty()
        && first_field.len() <= MAX_VERSION_LABEL_BYTES
        && first_field
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'+' | b'-' | b'_'));
    valid.then(|| first_field.to_owned())
}

/// FNV-1a a 64 bit, con wrapping aritmetico su 64 bit.
pub(crate) fn fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(FNV_OFFSET_BASIS, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(FNV_PRIME)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const S1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";

    #[test]
    fn canonical_uuid_is_lowercase_and_dashed() {
        assert!(is_canonical_uuid(S1));
        assert!(is_canonical_uuid("00000000-0000-0000-0000-000000000000"));
        for bad in [
            "",
            "NOT-A-UUID",
            "0B7C6A52-6F0E-4C1E-9D2A-1F3E5A7B9C01",
            "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c0",
            "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01 ",
            "0b7c6a526f0e4c1e9d2a1f3e5a7b9c01",
            "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c0g",
            "{0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01}",
        ] {
            assert!(!is_canonical_uuid(bad), "{bad}");
        }
    }

    #[test]
    fn identity_follows_the_table_of_the_specification() {
        let session = session_id(S1, 4242, 1_796_398_588_002).expect("sessione");
        assert_eq!(
            session.as_str(),
            "cc:0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01:4242:1796398588002"
        );
        let execution = execution_id(4242, 1_796_398_588_002).expect("esecuzione");
        assert_eq!(execution.as_str(), "4242:1796398588002");
        let conversation = conversation_id(S1).expect("conversazione");
        assert_eq!(conversation.as_str(), S1);
        // Un sessionId che non è un UUID canonico non produce identificatori.
        assert!(session_id("NOT-A-UUID", 1, 1).is_none());
        assert!(conversation_id("NOT-A-UUID").is_none());
        assert!(session_id(S1, 0, 1).is_none());
        assert!(execution_id(0, 1).is_none());
    }

    #[test]
    fn project_id_is_a_stable_fingerprint_of_the_canonical_cwd() {
        let a = project_id(Path::new("/t/root")).expect("progetto");
        let b = project_id(Path::new("/t/root")).expect("progetto");
        let c = project_id(Path::new("/t/root/sub")).expect("progetto");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(a.as_str().starts_with("cc.p."));
        assert_eq!(a.as_str().len(), "cc.p.".len() + 16);
        assert!(
            a.as_str()["cc.p.".len()..]
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        );
    }

    #[test]
    fn fnv1a_matches_the_reference_vectors() {
        assert_eq!(fingerprint(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fingerprint(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fingerprint(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn project_label_is_the_last_component_or_nothing() {
        assert_eq!(project_label(Path::new("/t/root")), Some("root".to_owned()));
        assert_eq!(
            project_label(Path::new("/t/root/sub/")),
            Some("sub".to_owned())
        );
        assert_eq!(project_label(Path::new("/")), None);
        let long = "x".repeat(MAX_SHORT_TEXT_CHARS + 1);
        assert_eq!(project_label(&Path::new("/t").join(&long)), None);
        assert_eq!(project_label(&Path::new("/t").join("a\nb")), None);
        assert_eq!(
            project_label(&Path::new("/t").join("a".repeat(4))),
            Some("aaaa".to_owned())
        );
    }

    #[test]
    fn short_text_follows_the_contract_rules() {
        assert!(is_short_text("Bash: ls"));
        assert!(is_short_text(&"x".repeat(MAX_SHORT_TEXT_CHARS)));
        assert!(is_short_text("scrivi «ciao»"));
        assert!(!is_short_text(""));
        assert!(!is_short_text(&"x".repeat(MAX_SHORT_TEXT_CHARS + 1)));
        for control in ["a\nb", "a\tb", "a\rb", "a\u{0}b", "a\u{7f}b", "a\u{85}b"] {
            assert!(!is_short_text(control), "{control:?}");
        }
        // Un testo di 256 caratteri, anche multibyte, resta ammesso.
        assert!(is_short_text(&"\u{1D11E}".repeat(MAX_SHORT_TEXT_CHARS)));
        // La regola del contratto è la sola per il `reason` di un rifiuto,
        // che scrive chi approva: un segno tipografico non lo invalida.
        assert!(is_short_text("Nope 🙅\u{200D}♂️"));
        assert!(is_short_text(" texte \u{200E}copié"));
    }

    #[test]
    fn shown_text_refuses_the_deceptive_characters() {
        assert!(is_shown_text("Bash: printf totum-m5 > effect.txt"));
        assert!(is_shown_text("scrivi «ciao» € \u{1D11E}"));
        // Tutto ciò che il contratto rifiuta, e poi i caratteri ingannevoli.
        for refused in ["", "a\nb", &"x".repeat(MAX_SHORT_TEXT_CHARS + 1)] {
            assert!(!is_shown_text(refused), "{refused:?}");
        }
        for character in DECEPTIVE.chars() {
            let text = format!("a{character}b");
            assert!(
                is_short_text(&text),
                "il contratto lo ammette: U+{:04X}",
                character as u32
            );
            assert!(
                !is_shown_text(&text),
                "chi approva non deve leggerlo: U+{:04X}",
                character as u32
            );
        }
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
    fn deceptive_characters_are_exactly_those_of_the_specification() {
        for character in DECEPTIVE.chars() {
            assert!(is_deceptive(character), "U+{:04X}", character as u32);
        }
        // I caratteri di controllo, tutti e sessantacinque.
        for code in (0x00..=0x1F).chain(0x7F..=0x9F) {
            assert!(
                is_deceptive(char::from_u32(code).expect("Cc")),
                "U+{code:04X}"
            );
        }
        // I vicini non elencati restano com'erano: nessun altro formato,
        // spazio o separatore entra nell'insieme per vicinanza.
        for character in "\u{061B}\u{061D}\u{00AD}\u{034F}\u{180E}\u{200A}\u{2010}\u{2027}\u{202F}\u{2065}\u{206A}\u{206F}\u{2070}\u{FE01}\u{FEFE}\u{00A0}\u{2026}".chars()
        {
            assert!(!is_deceptive(character), "U+{:04X}", character as u32);
        }
        // Su tutto Unicode l'insieme è esattamente quello: i 65 controlli
        // (`Cc`: U+0000–U+001F e U+007F–U+009F) più i 23 caratteri elencati
        // dalla specifica.
        let count = (char::MIN..=char::MAX)
            .filter(|character| is_deceptive(*character))
            .count();
        assert_eq!(DECEPTIVE.chars().count(), 23);
        assert_eq!(count, 65 + DECEPTIVE.chars().count());
    }

    #[test]
    fn a_sha256_digest_is_64_lowercase_hexadecimal_characters() {
        assert!(is_sha256_hex(
            "fef624c22d0aff5a51a7d5e4fa2771016cc2149e8ab40c452409d9ad45f3c1b5"
        ));
        for bad in [
            "",
            "fef624c22d0aff5a51a7d5e4fa2771016cc2149e8ab40c452409d9ad45f3c1b",
            "fef624c22d0aff5a51a7d5e4fa2771016cc2149e8ab40c452409d9ad45f3c1b55",
            "FEF624C22D0AFF5A51A7D5E4FA2771016CC2149E8AB40C452409D9AD45F3C1B5",
            "fef624c22d0aff5a51a7d5e4fa2771016cc2149e8ab40c452409d9ad45f3c1bg",
            "fef624c22d0aff5a51a7d5e4fa2771016cc2149e8ab40c452409d9ad45f3c1b ",
        ] {
            assert!(!is_sha256_hex(bad), "{bad:?}");
        }
    }

    #[test]
    fn version_label_follows_the_contract_rules() {
        assert_eq!(version_label("2.1.332").as_deref(), Some("2.1.332"));
        assert_eq!(
            version_label("2.1.0-beta.1+build").as_deref(),
            Some("2.1.0-beta.1+build")
        );
        assert_eq!(version_label(""), None);
        assert_eq!(version_label("2.1.332 (Claude Code)"), None);
        assert_eq!(
            version_label(&"1".repeat(MAX_VERSION_LABEL_BYTES + 1)),
            None
        );
    }
}
