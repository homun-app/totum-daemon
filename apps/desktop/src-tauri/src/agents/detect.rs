//! Dove sono gli strumenti degli agenti su questo computer (DA4b).
//!
//! Claude Code è il primo eseguibile `claude` fra le cartelle della casa,
//! quelle di sistema e quelle del `PATH` dell'applicazione; ZCode è il
//! pacchetto `.app`, di sistema o della casa, con il suo eseguibile e la sua
//! CLI. Si guarda soltanto: nessuna cartella viene creata e nessun programma
//! viene avviato.
//!
//! Le cartelle sono parametri, così le prove usano cartelle finte: mai
//! `~/.claude`, mai `/Applications` e mai un `claude` vero.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Le cartelle della casa in cui `claude` viene cercato, prima delle altre.
pub const HOME_DIRECTORIES: [&str; 2] = [".local/bin", ".claude/local"];

/// Le cartelle di sistema in cui `claude` viene cercato, dopo quelle della
/// casa e prima di quelle del `PATH`.
pub const SYSTEM_DIRECTORIES: [&str; 3] = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"];

/// Il nome dell'eseguibile di Claude Code.
pub const CLAUDE: &str = "claude";

/// La cartella di sistema in cui si cerca il pacchetto di ZCode.
pub const APPLICATIONS: &str = "/Applications";

/// Il pacchetto di ZCode e i due file che servono all'adapter: l'eseguibile
/// Electron, che fa da runtime, e la CLI `app-server`.
pub const ZCODE_APP: &str = "ZCode.app";
pub const ZCODE_EXECUTABLE: &str = "Contents/MacOS/ZCode";
pub const ZCODE_CLI: &str = "Contents/Resources/glm/zcode.cjs";

/// Il primo eseguibile `claude` sul computer dell'utente, fra le cartelle
/// della casa, quelle di sistema date e quelle del `PATH`.
pub fn claude_in(
    home: &Path,
    system_directories: &[PathBuf],
    path: Option<&OsStr>,
) -> Option<PathBuf> {
    let mut directories: Vec<PathBuf> = HOME_DIRECTORIES
        .iter()
        .map(|directory| home.join(directory))
        .collect();
    directories.extend_from_slice(system_directories);
    // Le cartelle relative del `PATH` non si guardano: cambiano col tempo e
    // non sono un luogo dove installare un programma.
    if let Some(path) = path {
        directories.extend(std::env::split_paths(path).filter(|path: &PathBuf| path.is_absolute()));
    }
    directories
        .into_iter()
        .map(|directory| directory.join(CLAUDE))
        .find(|candidate| executable(candidate))
}

/// Il pacchetto di ZCode: `<applicazioni>/ZCode.app` oppure
/// `~/Applications/ZCode.app`, con l'eseguibile e la CLI.
pub fn zcode_in(home: &Path, applications: &Path) -> Option<PathBuf> {
    [
        applications.join(ZCODE_APP),
        home.join("Applications").join(ZCODE_APP),
    ]
    .into_iter()
    .find(|app| app.join(ZCODE_EXECUTABLE).is_file() && app.join(ZCODE_CLI).is_file())
}

/// Un file che si può eseguire: un file regolare — anche per un collegamento
/// — col permesso di esecuzione.
fn executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    metadata.is_file() && may_execute(&metadata)
}

#[cfg(unix)]
fn may_execute(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;

    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn may_execute(_metadata: &std::fs::Metadata) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::super::testkit::{file, scratch};
    use super::*;

    #[test]
    fn claude_is_the_first_executable_of_the_home_then_the_system_then_the_path() {
        let scratch = scratch("detect");
        let home = scratch.join("home");
        let system = scratch.join("system");
        let path = scratch.join("path");
        let system_directories = [system.clone()];

        // Niente da nessuna parte: non trovato.
        assert_eq!(claude_in(&home, &system_directories, None), None);
        let everything = std::env::join_paths([&system, &path]).expect("PATH di prova");
        assert_eq!(
            claude_in(&home, &system_directories, Some(&everything)),
            None
        );

        // Un file che non è eseguibile non conta.
        file(&home.join(".local/bin").join(CLAUDE), false);
        assert_eq!(
            claude_in(&home, &system_directories, Some(&everything)),
            None
        );

        // `~/.claude/local/claude` viene prima delle cartelle di sistema e del
        // `PATH`, anche se quelle contengono un eseguibile.
        let local = file(&home.join(".claude/local").join(CLAUDE), true);
        file(&system.join(CLAUDE), true);
        file(&path.join(CLAUDE), true);
        assert_eq!(
            claude_in(&home, &system_directories, Some(&everything)),
            Some(local.clone())
        );

        // `~/.local/bin` viene prima di `~/.claude/local`: reso eseguibile, vince.
        let local_bin = file(&home.join(".local/bin").join(CLAUDE), true);
        assert_eq!(
            claude_in(&home, &system_directories, Some(&everything)),
            Some(local_bin.clone())
        );

        // Senza quelli della casa, la prima cartella di sistema; e le cartelle
        // del `PATH` vengono dopo, nell'ordine in cui sono elencate.
        let _ = std::fs::remove_file(&local);
        let _ = std::fs::remove_file(&local_bin);
        let in_system = system.join(CLAUDE);
        assert_eq!(
            claude_in(&home, &system_directories, Some(&everything)),
            Some(in_system.clone())
        );
        let _ = std::fs::remove_file(&in_system);
        let only_path = std::env::join_paths([&path, &system]).expect("PATH di prova");
        assert_eq!(
            claude_in(&home, &system_directories, Some(&only_path)),
            Some(path.join(CLAUDE))
        );

        // Una cartella relativa del `PATH` non si guarda.
        let relative =
            std::env::join_paths([PathBuf::from("bin"), path.clone()]).expect("PATH di prova");
        assert_eq!(
            claude_in(&home, &system_directories, Some(&relative)),
            Some(path.join(CLAUDE))
        );

        // Le cartelle di sistema sono un parametro: l'applicazione passa
        // quelle costanti, una prova può non passarne nessuna — così non
        // trova mai un `claude` vero.
        let nowhere = scratch.join("empty");
        assert_eq!(claude_in(&nowhere, &[], None), None);
        let empty_path = std::env::join_paths([&nowhere]).expect("PATH di prova");
        assert_eq!(claude_in(&nowhere, &[], Some(&empty_path)), None);

        std::fs::remove_dir_all(&scratch).ok();
    }

    #[test]
    fn zcode_is_the_app_bundle_with_its_executable_and_its_cli() {
        let scratch = scratch("zcode");
        let home = scratch.join("home");
        let applications = scratch.join("Applications");

        // Senza pacchetto, o con un pacchetto incompleto, non trovato.
        assert_eq!(zcode_in(&home, &applications), None);
        let system = applications.join(ZCODE_APP);
        file(&system.join(ZCODE_EXECUTABLE), true);
        assert_eq!(zcode_in(&home, &applications), None, "manca la CLI");
        let _ = std::fs::remove_file(system.join(ZCODE_EXECUTABLE));
        file(&system.join(ZCODE_CLI), true);
        assert_eq!(zcode_in(&home, &applications), None, "manca l'eseguibile");

        // Di sistema, se c'è; altrimenti quello della casa.
        file(&system.join(ZCODE_EXECUTABLE), true);
        let own = home.join("Applications").join(ZCODE_APP);
        file(&own.join(ZCODE_EXECUTABLE), true);
        file(&own.join(ZCODE_CLI), true);
        assert_eq!(zcode_in(&home, &applications), Some(system.clone()));

        let _ = std::fs::remove_dir_all(&system);
        assert_eq!(zcode_in(&home, &applications), Some(own));

        std::fs::remove_dir_all(&scratch).ok();
    }

    #[test]
    fn a_directory_named_like_the_executable_is_not_an_executable() {
        let scratch = scratch("directory");
        let home = scratch.join("home");
        std::fs::create_dir_all(home.join(".local/bin").join(CLAUDE)).expect("cartella");
        assert_eq!(claude_in(&home, &[], Some(std::ffi::OsStr::new(""))), None);
        std::fs::remove_dir_all(&scratch).ok();
    }
}
