//! Attrezzatura delle prove dal vivo (ADR-025, garanzia 2): la pulizia
//! cancella soltanto i file creati da una sessione di prova, identificati per
//! `session_id`, mai per pattern.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Estensione del transcript di una sessione nella directory del progetto.
const TRANSCRIPT_SUFFIX: &str = ".jsonl";

/// Sottodirectory della directory del progetto che Claude Code crea vuota.
const MEMORY_DIR: &str = "memory";

/// Esito della pulizia di una sessione di prova.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CleanupReport {
    /// File e directory rimossi, in ordine di rimozione.
    pub removed: Vec<PathBuf>,
}

/// Rimuove i file che Claude Code ha creato per la sessione di prova
/// `session_id` sotto `claude_dir` (la directory di configurazione, di norma
/// `~/.claude`). Regole in `docs/plans/mvp-m4-claude-code-observe.md`, sezione
/// «Pulizia (garanzia 2)».
///
/// 1. Un `session_id` che non è un UUID in forma canonica minuscola è un
///    errore `InvalidInput` e nessuna operazione segue: niente separatori,
///    niente `..`, niente caratteri jolly.
/// 2. Per ogni directory diretta di `projects` che contiene un file regolare
///    `<session_id>.jsonl`, lo rimuove; se poi resta soltanto una sottodirectory
///    `memory` vuota rimuove anche quella e la directory, e se resta vuota
///    rimuove la directory. Sempre con rimozioni non ricorsive.
/// 3. Rimuove `session-env/<session_id>` solo se è una directory vuota.
/// 4. Non segue collegamenti simbolici, non usa pattern né espansioni, non
///    rimuove mai una directory non vuota e non tocca altri nomi. Una voce
///    assente non è un errore.
/// 5. Restituisce l'elenco dei percorsi rimossi nell'ordine.
pub fn cleanup_session(claude_dir: &Path, session_id: &str) -> io::Result<CleanupReport> {
    if !is_canonical_uuid(session_id) {
        return Err(invalid_input(
            "session_id non è un UUID in forma canonica minuscola",
        ));
    }
    let mut report = CleanupReport::default();
    clean_projects(claude_dir, session_id, &mut report)?;
    let env = claude_dir.join("session-env").join(session_id);
    if let Some(removed) = remove_dir_if_empty(&env)? {
        report.removed.push(removed);
    }
    Ok(report)
}

/// Il transcript e le directory vuote, in ogni directory di progetto.
fn clean_projects(
    claude_dir: &Path,
    session_id: &str,
    report: &mut CleanupReport,
) -> io::Result<()> {
    let entries = match fs::read_dir(claude_dir.join("projects")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let project = entry?.path();
        // Solo voci dirette che sono directory reali: un collegamento non si
        // segue.
        if !is_real_directory(&project)? {
            continue;
        }
        // Si tocca soltanto un progetto che contiene il transcript della
        // sessione, come file regolare.
        let transcript = project.join(format!("{session_id}{TRANSCRIPT_SUFFIX}"));
        if !is_regular_file(&transcript)? {
            continue;
        }
        fs::remove_file(&transcript)?;
        report.removed.push(transcript);
        let memory = project.join(MEMORY_DIR);
        if is_only_entry(&project, MEMORY_DIR)?
            && is_real_directory(&memory)?
            && let Some(removed) = remove_dir_if_empty(&memory)?
        {
            report.removed.push(removed);
        }
        if let Some(removed) = remove_dir_if_empty(&project)? {
            report.removed.push(removed);
        }
    }
    Ok(())
}

/// Vero se `path` è un file regolare (un collegamento simbolico non lo è).
fn is_regular_file(path: &Path) -> io::Result<bool> {
    Ok(fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_file()))
}

/// Vero se `path` è una directory reale (un collegamento simbolico non lo è).
fn is_real_directory(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(metadata.file_type().is_dir()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Vero se `path` è una directory reale e vuota.
fn is_empty_directory(path: &Path) -> io::Result<bool> {
    if !is_real_directory(path)? {
        return Ok(false);
    }
    match fs::read_dir(path) {
        // Una voce non leggibile conta come presente: si resta conservatori.
        Ok(mut entries) => Ok(entries.next().is_none()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Vero se `name` è l'unica voce diretta di `dir`.
fn is_only_entry(dir: &Path, name: &str) -> io::Result<bool> {
    let mut entries = fs::read_dir(dir)?;
    let Some(first) = entries.next() else {
        return Ok(false);
    };
    let only = first?.file_name() == name;
    Ok(only && entries.next().is_none())
}

/// Rimuove `path` soltanto se è una directory vuota; restituisce il percorso
/// rimosso, o `None` se non c'era o non era vuota.
fn remove_dir_if_empty(path: &Path) -> io::Result<Option<PathBuf>> {
    if !is_empty_directory(path)? {
        return Ok(None);
    }
    match fs::remove_dir(path) {
        Ok(()) => Ok(Some(path.to_path_buf())),
        // Divenuta non vuota nel frattempo: resta intatta.
        Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(None),
        Err(error) => Err(error),
    }
}

/// Vero se `value` è un UUID in forma canonica minuscola (8-4-4-4-12).
fn is_canonical_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
        })
}

fn invalid_input(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    const S1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tm4-unit-cleanup-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        fs::create_dir_all(&dir).expect("directory di prova");
        dir
    }

    #[test]
    fn canonical_uuid_is_lowercase_and_dashed() {
        assert!(is_canonical_uuid(S1));
        for bad in [
            "NOT-A-UUID",
            "",
            "../projects",
            "0B7C6A52-6F0E-4C1E-9D2A-1F3E5A7B9C01",
            "*",
        ] {
            assert!(!is_canonical_uuid(bad), "{bad}");
        }
        assert!(!is_canonical_uuid(&format!("{S1}.jsonl")));
    }

    #[test]
    fn an_absent_claude_dir_is_not_an_error() {
        let root = temp_dir();
        let report = cleanup_session(&root.join("absent"), S1).expect("pulizia");
        assert!(report.removed.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_project_without_the_transcript_is_left_alone() {
        let root = temp_dir();
        let empty = root.join("projects/-empty");
        fs::create_dir_all(&empty).expect("progetto vuoto");
        let report = cleanup_session(&root, S1).expect("pulizia");
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert!(empty.exists());
        let _ = fs::remove_dir_all(&root);
    }
}
