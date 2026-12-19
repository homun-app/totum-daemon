//! La precedenza fra versioni, come in semver 2.0.0. Serve a contare le novità
//! fra la versione vista la volta prima e quella in esecuzione senza fidarsi
//! dell'ordine del file — e senza una crate: `1.0.0-beta.2` viene prima di
//! `1.0.0`, `1.0.0-alpha` prima di `1.0.0-alpha.1`, i numeri vengono prima
//! delle lettere e i metadati di build non contano.
//!
//! Si accetta il semver rigoroso: tre numeri senza zeri iniziali, un
//! pre-rilascio e dei metadati di build facoltativi. Altro non è una versione
//! e [`Precedence::parse`] risponde `None`.

use std::cmp::Ordering;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Precedence {
    major: u64,
    minor: u64,
    patch: u64,
    /// Vuoto per una versione senza pre-rilascio.
    pre: Vec<Identifier>,
}

/// Un identificatore del pre-rilascio. L'ordine derivato è quello di semver:
/// i numerici vengono prima di quelli con lettere, e fra numeri vale il valore.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Identifier {
    Numeric(u64),
    Text(String),
}

impl Precedence {
    pub fn parse(version: &str) -> Option<Self> {
        // I metadati di build non contano: via.
        let core = match version.split_once('+') {
            Some((core, build)) => {
                identifiers(build)?;
                core
            }
            None => version,
        };
        let (numbers, pre) = match core.split_once('-') {
            Some((numbers, pre)) => (numbers, Some(pre)),
            None => (core, None),
        };
        let mut numbers = numbers.split('.');
        let major = number(numbers.next()?)?;
        let minor = number(numbers.next()?)?;
        let patch = number(numbers.next()?)?;
        if numbers.next().is_some() {
            return None;
        }
        let pre = match pre {
            None => Vec::new(),
            // Un trattino senza nulla dopo non è un pre-rilascio.
            Some("") => return None,
            Some(pre) => identifiers(pre)?
                .iter()
                .map(|identifier| pre_release(identifier))
                .collect::<Option<Vec<_>>>()?,
        };
        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl Precedence {
    /// La versione porta un pre-rilascio: una Beta di un canale, non una
    /// Stable.
    pub fn is_pre_release(&self) -> bool {
        !self.pre.is_empty()
    }
}

impl PartialOrd for Precedence {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Precedence {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                // Una versione senza pre-rilascio viene dopo ogni sua
                // pre-rilascio; due senza si equivalgono.
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                // Identificatore per identificatore; a parità, la lista più
                // corta viene prima — come fa l'ordine dei vettori.
                (false, false) => self.pre.cmp(&other.pre),
            })
    }
}

/// Un numero di semver: cifre senza zero iniziale, a parte lo zero.
fn number(digits: &str) -> Option<u64> {
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if digits.len() > 1 && digits.starts_with('0') {
        return None;
    }
    digits.parse().ok()
}

/// Un identificatore di pre-rilascio: soltanto cifre è un numero — senza zero
/// iniziale, come richiede semver —, altrimenti lettere, cifre e trattini.
fn pre_release(identifier: &str) -> Option<Identifier> {
    if identifier.bytes().all(|byte| byte.is_ascii_digit()) {
        number(identifier).map(Identifier::Numeric)
    } else if alphanumeric(identifier) {
        Some(Identifier::Text(identifier.to_owned()))
    } else {
        None
    }
}

/// Una lista di identificatori separati da punti, ciascuno non vuoto e fatto
/// di lettere, cifre e trattini: è la regola di semver per il pre-rilascio e
/// per i metadati di build.
fn identifiers(list: &str) -> Option<Vec<&str>> {
    let parts: Vec<&str> = list.split('.').collect();
    if parts.iter().all(|part| alphanumeric(part)) {
        Some(parts)
    } else {
        None
    }
}

fn alphanumeric(identifier: &str) -> bool {
    !identifier.is_empty()
        && identifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

#[cfg(test)]
mod tests {
    use super::Precedence;

    fn parse(version: &str) -> Precedence {
        Precedence::parse(version).expect("versione semantica")
    }

    #[test]
    fn the_precedence_is_that_of_semver() {
        // L'ordine di semver 2.0.0, §11, dalla più piccola alla più grande.
        let ordered = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
            "1.0.1",
            "1.1.0",
            "2.0.0",
            "2.0.1",
            "2.1.0",
            "10.0.0",
        ];
        for pair in ordered.windows(2) {
            assert!(parse(pair[0]) < parse(pair[1]), "{} < {}", pair[0], pair[1]);
            assert!(parse(pair[1]) > parse(pair[0]), "{} > {}", pair[1], pair[0]);
        }
        // I numeri vengono prima delle lettere, a parità di posizione.
        assert!(parse("1.0.0-1") < parse("1.0.0-alpha"));
        assert!(parse("1.0.0-alpha.9") < parse("1.0.0-alpha.10"));
        // A parità di identificatori, la lista più corta viene prima.
        assert!(parse("1.0.0-alpha") < parse("1.0.0-alpha.0"));
    }

    #[test]
    fn the_build_metadata_does_not_count() {
        assert_eq!(parse("1.2.3+build.7"), parse("1.2.3"));
        assert_eq!(parse("1.2.3-rc.1+linux"), parse("1.2.3-rc.1"));
        assert!(parse("1.2.3+build") < parse("1.2.4"));
    }

    #[test]
    fn only_strict_semantic_versions_are_versions() {
        for version in [
            "0.1.0",
            "0.1.0-beta.1",
            "0.1.0-rc.1",
            "1.2.3-0",
            "1.2.3-alpha-beta",
            "1.2.3+a.b-c",
            "0.0.0",
            "1.0.0-x.7.z.92+exp.sha.5114f85",
        ] {
            assert!(Precedence::parse(version).is_some(), "{version}");
        }
        for version in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "01.2.3",
            "1.02.3",
            "1.2.03",
            "1.2.3-",
            "1.2.3+",
            "1.2.3-a..b",
            "1.2.3-a.",
            "1.2.3-01",
            "1.2.3-α",
            "1.2.3+a..b",
            "1.2.3+a.",
            "1.2.3+ä",
            "v1.2.3",
            " 1.2.3",
            "1.2.3 ",
            "1.2.3\n",
            "-1.2.3",
            "1.2.3-rc.01",
            "99999999999999999999.0.0",
            "1.2.3-99999999999999999999",
        ] {
            assert_eq!(Precedence::parse(version), None, "{version:?}");
        }
        // Un pre-rilascio con più trattini è lecito: il primo separa.
        assert!(Precedence::parse("1.2.3-rc-1").is_some());
        assert!(Precedence::parse("1.2.3-a-b.c").is_some());
    }

    #[test]
    fn only_a_version_with_a_pre_release_is_on_a_beta_channel() {
        for version in ["0.1.0", "1.2.3", "1.2.3+build.7", "0.0.0"] {
            assert!(!parse(version).is_pre_release(), "{version}");
        }
        for version in [
            "0.1.0-beta.1",
            "1.0.0-rc.1",
            "1.0.0-alpha",
            "1.2.3-rc-1",
            "1.0.0-x.7.z.92+exp.sha.5114f85",
        ] {
            assert!(parse(version).is_pre_release(), "{version}");
        }
    }
}
