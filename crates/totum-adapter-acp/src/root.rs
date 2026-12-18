use std::path::{Component, Path, PathBuf};

/// Radice osservata: ogni sessione dichiarata deve avere la directory di
/// lavoro sulla stessa radice logica, confrontata per componenti e non per
/// prefisso di stringa.
#[derive(Clone, Debug)]
pub struct ObserveRoot {
    lexical: PathBuf,
    canonical: Option<PathBuf>,
}

impl ObserveRoot {
    pub fn new(path: &Path) -> Result<Self, String> {
        if !path.is_absolute() {
            return Err("observe root must be absolute".into());
        }
        let lexical = lexical_normalize(path);
        if lexical.as_os_str().is_empty() {
            return Err("observe root must not be empty".into());
        }
        let canonical = path.canonicalize().ok();
        Ok(Self { lexical, canonical })
    }

    pub fn path(&self) -> &Path {
        &self.lexical
    }

    /// Vero se `candidate` è la radice o un suo discendente.
    pub fn admits(&self, candidate: &Path) -> bool {
        if !candidate.is_absolute() {
            return false;
        }
        let lexical = lexical_normalize(candidate);
        if lexical.starts_with(&self.lexical) {
            return true;
        }
        match (&self.canonical, lexical.canonicalize().ok()) {
            (Some(root), Some(canonical)) => canonical.starts_with(root),
            _ => false,
        }
    }
}

/// Normalizza `.` e `..` senza toccare il filesystem; oltre la radice i `..`
/// restano e non vengono risolti.
pub fn lexical_normalize(path: &Path) -> PathBuf {
    let mut parts: Vec<Component<'_>> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(parts.last(), Some(Component::Normal(_))) {
                    parts.pop();
                } else if !matches!(
                    parts.last(),
                    Some(Component::RootDir | Component::Prefix(_))
                ) {
                    parts.push(component);
                }
            }
            other => parts.push(other),
        }
    }
    let mut normalized = PathBuf::new();
    for part in parts {
        normalized.push(part.as_os_str());
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admits_only_component_descendants() {
        let root = ObserveRoot::new(Path::new("/tmp/work")).unwrap();
        assert!(root.admits(Path::new("/tmp/work")));
        assert!(root.admits(Path::new("/tmp/work/sub/../sub")));
        assert!(root.admits(Path::new("/tmp/work/a")));
        // Una directory che condivide il prefisso come stringa non è dentro.
        assert!(!root.admits(Path::new("/tmp/work-evil/a")));
        assert!(!root.admits(Path::new("/tmp/work/../other")));
        assert!(!root.admits(Path::new("tmp/work")));
        assert!(!root.admits(Path::new("/tmp")));
    }
}
