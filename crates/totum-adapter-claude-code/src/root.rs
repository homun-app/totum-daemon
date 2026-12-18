//! Filtro della radice osservata (garanzia 1).
//!
//! L'adapter osserva soltanto sessioni il cui `cwd` è la radice osservata o vi
//! discende. Il confronto è per componenti di percorso, non per prefisso di
//! stringa: con radice `/t/root`, `/t/root-evil` resta fuori. Entrambi i
//! percorsi si canonicalizzano quando esistono (su macOS `/tmp` è
//! `/private/tmp`); un percorso che non si canonicalizza si normalizza
//! soltanto lessicalmente e si confronta così com'è. Un esito dubbio non ammette
//! mai la voce.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// Radice osservata, pronta per i confronti per componenti.
#[derive(Debug, Clone)]
pub(crate) struct ObserveRoot {
    /// Radice canonica, o così com'è se non esiste: è quella passata alla CLI.
    path: PathBuf,
    /// Componenti della radice dopo normalizzazione lessicale.
    components: Vec<OsString>,
}

impl ObserveRoot {
    pub(crate) fn new(path: &Path) -> Self {
        let path = canonical_or_as_is(path);
        let components = lexical_components(&path);
        Self { path, components }
    }

    /// Radice canonica (o così com'è, se non esiste).
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// `cwd` canonico se è la radice o vi discende, altrimenti `None`.
    pub(crate) fn admit(&self, cwd: &str) -> Option<PathBuf> {
        let path = Path::new(cwd);
        if !path.is_absolute() {
            return None;
        }
        let canonical = canonical_or_as_is(path);
        let components = lexical_components(&canonical);
        if components.starts_with(&self.components) {
            Some(canonical)
        } else {
            None
        }
    }
}

/// Percorso canonico se esiste, altrimenti così com'è.
fn canonical_or_as_is(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Componenti normalizzate lessicalmente, senza toccare il filesystem.
///
/// `..` risale: un percorso che esce dalla radice e rientra con `..` non la
/// contiene. È il minimo garantito quando il percorso non si canonicalizza.
fn lexical_components(path: &Path) -> Vec<OsString> {
    let mut components = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => components.push(part.to_os_string()),
            Component::ParentDir => {
                components.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    components
}

#[cfg(test)]
mod tests {
    use super::*;

    fn components(path: &str) -> Vec<OsString> {
        lexical_components(Path::new(path))
    }

    fn os(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn lexical_components_normalize_dots() {
        assert_eq!(components("/t/root"), os(&["t", "root"]));
        assert_eq!(components("/t/root/./sub/"), os(&["t", "root", "sub"]));
        assert_eq!(components("/t/root/../other"), os(&["t", "other"]));
        assert_eq!(components("/t/root/.."), os(&["t"]));
        // `..` sopra la radice non produce componenti.
        assert_eq!(components("/.."), os(&[]));
        assert_eq!(components("/"), os(&[]));
    }

    #[test]
    fn non_existing_paths_compare_lexically() {
        let root = ObserveRoot::new(Path::new("/t/root/none"));
        assert_eq!(root.path(), Path::new("/t/root/none"));
        assert_eq!(
            root.admit("/t/root/none").as_deref(),
            Some(Path::new("/t/root/none"))
        );
        assert_eq!(
            root.admit("/t/root/none/sub").as_deref(),
            Some(Path::new("/t/root/none/sub"))
        );
        assert_eq!(root.admit("/t/root/none-evil"), None);
        assert_eq!(root.admit("/t/root"), None);
        assert_eq!(root.admit("/t/root/none/../other"), None);
        assert_eq!(root.admit("/"), None);
        assert_eq!(root.admit("relative/none"), None);
        assert_eq!(root.admit(""), None);
    }

    #[test]
    fn existing_paths_compare_canonically() {
        use std::fs;

        // Una directory reale: su macOS la directory temporanea è un
        // collegamento a `/private/...`, quindi la canonicalizzazione conta.
        let base = std::env::temp_dir().join(format!(
            "tm4-unit-root-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        fs::create_dir_all(base.join("root/sub")).expect("directory di prova");
        let root = ObserveRoot::new(&base.join("root"));
        let canonical_root = base.join("root").canonicalize().expect("radice");
        assert_eq!(root.path(), canonical_root.as_path());
        let text = |path: &Path| path.to_str().expect("utf-8").to_owned();
        assert_eq!(
            root.admit(&text(&base.join("root"))),
            Some(canonical_root.clone())
        );
        assert_eq!(
            root.admit(&text(&base.join("root/sub"))),
            Some(canonical_root.join("sub"))
        );
        // Una directory omonima che non esiste non si canonicalizza e non
        // coincide: il confronto resta per componenti.
        assert_eq!(root.admit("/t/root"), None);
        assert!(root.admit("/").is_none());
        let _ = fs::remove_dir_all(&base);
    }
}
