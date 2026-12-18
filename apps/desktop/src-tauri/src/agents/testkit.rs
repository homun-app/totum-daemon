//! L'attrezzatura delle prove degli agenti: cartelle e file finti, sempre
//! sotto la cartella temporanea del processo. Mai `~/.claude`, mai
//! `/Applications`, mai il profilo reale.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// Una cartella di prova univoca, già creata: chi la usa la rimuove.
pub(super) fn scratch(label: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!(
        "totum-desktop-agents-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("cartella di prova");
    directory
}

/// Un file, eseguibile se chiesto: nelle prove fa da programma, da `claude`
/// finto a binario dell'adapter.
pub(super) fn file(path: &Path, executable: bool) -> PathBuf {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("cartella di prova");
    }
    std::fs::write(path, b"#!/bin/sh\nexit 0\n").expect("file di prova");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mode = if executable { 0o755 } else { 0o644 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .expect("permessi di prova");
    }
    #[cfg(not(unix))]
    let _ = executable;
    path.to_path_buf()
}
