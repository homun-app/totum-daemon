use std::process::Command;

fn totum() -> Command {
    Command::new(env!("CARGO_BIN_EXE_totum"))
}

#[test]
fn version_reports_cli_version() {
    let output = totum().arg("--version").output().unwrap();

    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("totum {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert!(output.stderr.is_empty());
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
#[test]
fn status_reports_connection_not_implemented() {
    let output = totum().arg("status").output().unwrap();

    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("totum "));
    assert!(stdout.contains("Collegamento al daemon: non implementato"));
    assert!(stdout.contains("Nessun controllo di raggiungibilità"));
    assert!(output.stderr.is_empty());
}

#[cfg(target_os = "windows")]
#[test]
fn status_without_a_daemon_exits_one() {
    let output = totum().arg("status").output().unwrap();

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty(), "nessun esito presunto");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("stato non disponibile"),
        "diagnosi redatta:\n{stderr}"
    );
    assert!(
        stderr.contains("endpoint amministrativo assente o non in ascolto"),
        "la causa è l'assenza del daemon:\n{stderr}"
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod local {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::totum;

    static NEXT: AtomicU32 = AtomicU32::new(0);

    /// Variabili d'ambiente che spostano la radice di stato sotto la base.
    fn totum_at(base: &Path) -> Command {
        let mut command = totum();
        command.env("HOME", base);
        #[cfg(target_os = "linux")]
        command.env("XDG_STATE_HOME", base.join("state"));
        command
    }

    /// Radice di stato per account sotto la base di prova.
    fn state_under(base: &Path) -> PathBuf {
        #[cfg(target_os = "macos")]
        {
            base.join("Library/Application Support/Totum")
        }
        #[cfg(target_os = "linux")]
        {
            base.join("state/totum")
        }
    }

    /// Primo componente del percorso della radice, da bloccare con un file.
    #[cfg(target_os = "macos")]
    fn blocked_component(base: &Path) -> PathBuf {
        base.join("Library")
    }

    #[cfg(target_os = "linux")]
    fn blocked_component(base: &Path) -> PathBuf {
        base.join("state")
    }

    pub struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        pub fn new(label: &str) -> Self {
            let base = Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .nth(2)
                .expect("radice del workspace")
                .join("target/cli-tests");
            fs::create_dir_all(&base).expect("directory base creabile");
            let path = base.join(format!(
                "{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir(&path).expect("directory di prova creabile");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                .expect("permessi della directory di prova");
            Self { path }
        }

        pub fn base(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn status_without_a_daemon_exits_one_without_creating_state() {
        let scratch = Scratch::new("status-absent");
        let output = totum_at(scratch.base())
            .arg("status")
            .output()
            .expect("totum eseguito");

        assert_eq!(
            output.status.code(),
            Some(1),
            "stderr:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty(), "nessun esito presunto");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.contains("stato non disponibile"),
            "diagnosi redatta:\n{stderr}"
        );
        assert!(
            stderr.contains("radice di stato assente"),
            "la causa è l'assenza del daemon:\n{stderr}"
        );
        assert!(
            fs::read_dir(scratch.base())
                .expect("directory leggibile")
                .next()
                .is_none(),
            "la scoperta non crea nulla: {:?}",
            fs::read_dir(scratch.base())
                .expect("directory leggibile")
                .map(|entry| entry.unwrap().file_name())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn status_refuses_an_unusable_ancestor_without_creating_anything() {
        // Il primo componente della radice è un file, non una directory: la
        // scoperta si ferma e non crea il resto della struttura.
        let scratch = Scratch::new("status-blocked");
        let blocked = blocked_component(scratch.base());
        fs::write(&blocked, b"non una directory").expect("file creato");
        let output = totum_at(scratch.base())
            .arg("status")
            .output()
            .expect("totum eseguito");

        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.contains("stato non disponibile"),
            "diagnosi presente:\n{stderr}"
        );
        assert!(
            !state_under(scratch.base()).exists(),
            "nessuna radice creata"
        );
        assert_eq!(fs::read(&blocked).unwrap(), b"non una directory");
    }
}
