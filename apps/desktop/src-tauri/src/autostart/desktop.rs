//! Il file XDG `autostart/totum.desktop` con cui l'applicazione si registra
//! all'accesso su Linux (DA5).
//!
//! Il file sta nella cartella `autostart` della configurazione dell'account —
//! `$XDG_CONFIG_HOME` se è impostata, altrimenti `~/.config` — ed è testo: una
//! desktop entry con `Exec` sul percorso dell'eseguibile dell'applicazione e la
//! riga `X-Totum-Owned=true`, che dice che il file è stato scritto da Totum.
//! Si scrive in modo atomico — un temporaneo nella stessa cartella,
//! sincronizzato e poi rinominato — con modalità 0600.
//!
//! La proprietà si riconosce dal contenuto. Un file con lo stesso nome senza
//! la riga di Totum — scritto da un altro programma o a mano —, un
//! collegamento o una cartella al suo posto, o un file con la riga di Totum
//! il cui `Exec` non si legge, non vengono mai sovrascritti né rimossi. Un
//! file di Totum che punta a un eseguibile diverso — l'applicazione è stata
//! spostata — è sostituito.
//!
//! `Exec` segue la specifica delle desktop entry: l'argomento è racchiuso fra
//! virgolette, con `"`, `` ` ``, `$` e `\` protetti da una barra rovesciata e
//! `%` raddoppiato perché non sembri un codice di campo. Valga la regola
//! generale delle stringhe — una barra rovesciata si scrive `\\` —, nel file
//! ogni protezione comincia con due barre, la forma che la specifica dice
//! univoca. Un percorso che non è testo UTF-8, non è assoluto o contiene
//! caratteri di controllo non si registra.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use super::{Error, Part, Registration};

/// Nome del file nella cartella `autostart`.
pub(super) const FILE_NAME: &str = "totum.desktop";

/// La riga che dice che il file è stato scritto da Totum.
const OWNED: &str = "X-Totum-Owned=true";

const HEADER: &str = "[Desktop Entry]\nType=Application\nName=Totum\nExec=";

/// Oltre questa dimensione un file non è una registrazione di Totum e non si
/// legge oltre.
const MAX_BYTES: u64 = 64 * 1024;

const TEMP_PREFIX: &str = ".totum.desktop.";
const TEMP_ATTEMPTS: u32 = 16;

static NEXT_TEMP: AtomicU32 = AtomicU32::new(0);

/// La registrazione dell'applicazione in un file `autostart/totum.desktop`.
pub(super) struct DesktopFile {
    /// La cartella `autostart` della configurazione dell'account.
    directory: PathBuf,
    executable: PathBuf,
}

impl DesktopFile {
    /// La registrazione sul file dato: in produzione quello della
    /// configurazione dell'account, nelle prove uno su cartella temporanea.
    pub(super) fn new(directory: PathBuf, executable: &Path) -> Self {
        Self {
            directory,
            executable: executable.to_path_buf(),
        }
    }

    /// La registrazione dell'eseguibile nella configurazione dell'account.
    ///
    /// Di produzione è Linux; nelle prove si compila su ogni sistema Unix,
    /// così il codice che solo Linux esegue si controlla anche altrove.
    #[cfg(any(target_os = "linux", test))]
    pub(super) fn current(executable: &Path) -> Result<Self, Error> {
        let directory = directory_of(
            std::env::var_os("XDG_CONFIG_HOME"),
            std::env::var_os("HOME"),
        )?;
        Ok(Self::new(directory, executable))
    }

    fn path(&self) -> PathBuf {
        self.directory.join(FILE_NAME)
    }
}

/// La cartella `autostart` della configurazione dell'account:
/// `$XDG_CONFIG_HOME/autostart`, oppure `~/.config/autostart`. Come per la
/// base directory dello stato nel daemon, una variabile vuota vale come
/// assente e una non assoluta è un errore, non un ripiego.
fn directory_of(config_home: Option<OsString>, home: Option<OsString>) -> Result<PathBuf, Error> {
    let base = match config_home.filter(|value| !value.is_empty()) {
        Some(value) => absolute("XDG_CONFIG_HOME", value)?,
        None => {
            let Some(value) = home else {
                return Err(Error::Environment {
                    variable: "HOME",
                    reason: "la variabile d'ambiente è assente",
                });
            };
            absolute("HOME", value)?.join(".config")
        }
    };
    Ok(base.join("autostart"))
}

fn absolute(variable: &'static str, value: OsString) -> Result<PathBuf, Error> {
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        return Err(Error::Environment {
            variable,
            reason: "il percorso non è assoluto",
        });
    }
    Ok(path)
}

impl Registration for DesktopFile {
    fn status(&self) -> Result<Part, Error> {
        Ok(match self.classify()? {
            Object::Absent => Part::Absent,
            Object::Owned { program } => Part::Registered { program },
            Object::Foreign { detail } => Part::Incompatible {
                detail: format!("{}: {detail}", self.path().display()),
            },
        })
    }

    fn install(&self) -> Result<(), Error> {
        super::refuse_elevated()?;
        // Il percorso si valida prima di toccare qualsiasi cosa.
        let document = document(&self.executable)?;
        match self.classify()? {
            Object::Owned { program } if program == self.executable => Ok(()),
            Object::Owned { .. } | Object::Absent => self.publish(&document),
            Object::Foreign { detail } => Err(Error::Foreign {
                path: self.path(),
                detail,
            }),
        }
    }

    fn remove(&self) -> Result<(), Error> {
        super::refuse_elevated()?;
        let path = self.path();
        match self.classify()? {
            Object::Absent => Ok(()),
            Object::Owned { .. } => fs::remove_file(&path)
                .map(|_| ())
                .map_err(|source| Error::Io { path, source }),
            Object::Foreign { detail } => Err(Error::Foreign { path, detail }),
        }
    }
}

/// Stato classificato del file.
enum Object {
    Absent,
    Owned { program: PathBuf },
    Foreign { detail: String },
}

impl DesktopFile {
    /// Il file com'è ora, senza crearne la cartella.
    fn classify(&self) -> Result<Object, Error> {
        let path = self.path();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Object::Absent);
            }
            Err(source) => return Err(Error::Io { path, source }),
        };
        if !metadata.file_type().is_file() {
            return Ok(Object::Foreign {
                detail: "al posto del file c'è un altro oggetto".to_owned(),
            });
        }
        let mut bytes = Vec::new();
        let read = fs::File::open(&path)
            .map_err(|source| Error::Io {
                path: path.clone(),
                source,
            })?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes);
        read.map_err(|source| Error::Io {
            path: path.clone(),
            source,
        })?;
        if bytes.len() as u64 > MAX_BYTES {
            return Ok(Object::Foreign {
                detail: format!("più grande di {MAX_BYTES} byte"),
            });
        }
        let Ok(text) = String::from_utf8(bytes) else {
            return Ok(Object::Foreign {
                detail: "contenuto non UTF-8".to_owned(),
            });
        };
        let (exec, owned) = entry_of(&text);
        if !owned {
            return Ok(Object::Foreign {
                detail: format!("non è stato scritto da Totum: manca la riga {OWNED}"),
            });
        }
        match exec.and_then(program_of_exec) {
            Some(program) => Ok(Object::Owned { program }),
            None => Ok(Object::Foreign {
                detail: format!("ha la riga {OWNED} ma un Exec non riconosciuto"),
            }),
        }
    }

    /// Scrive il documento in modo atomico: un temporaneo 0600 nella stessa
    /// cartella, sincronizzato e poi rinominato sopra il file. La rinomina
    /// sostituisce un file di Totum con un altro eseguibile e crea il file
    /// quando manca; chi legge trova sempre un documento intero. Il temporaneo
    /// sparisce se qualcosa fallisce.
    fn publish(&self, document: &str) -> Result<(), Error> {
        let directory = &self.directory;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)
            .map_err(|source| Error::Io {
                path: directory.clone(),
                source,
            })?;
        let mut opened = None;
        for _ in 0..TEMP_ATTEMPTS {
            let temporary = directory.join(format!(
                "{TEMP_PREFIX}{}.{counter}.tmp",
                std::process::id(),
                counter = NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            ));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)
            {
                Ok(file) => {
                    opened = Some((file, temporary));
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(source) => {
                    return Err(Error::Io {
                        path: temporary,
                        source,
                    });
                }
            }
        }
        let Some((mut file, temporary)) = opened else {
            return Err(Error::Detail(format!(
                "nessun nome temporaneo disponibile dopo {TEMP_ATTEMPTS} tentativi"
            )));
        };
        let path = self.path();
        let mut outcome = file
            .write_all(document.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        if outcome.is_ok() {
            outcome = fs::rename(&temporary, &path);
        }
        if let Err(source) = outcome {
            let _ = fs::remove_file(&temporary);
            return Err(Error::Io { path, source });
        }
        // La voce di directory, dove il sistema la sincronizza: un tentativo
        // senza garanzia, come per le preferenze dell'applicazione.
        if let Ok(handle) = fs::File::open(directory) {
            let _ = handle.sync_all();
        }
        Ok(())
    }
}

/// Il documento come viene scritto.
fn document(executable: &Path) -> Result<String, Error> {
    Ok(format!("{HEADER}{}\n{OWNED}\n", exec_value(executable)?))
}

/// Il valore di `Exec` per il percorso dell'eseguibile.
fn exec_value(program: &Path) -> Result<String, Error> {
    let text = program_text(program)?;
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for character in text.chars() {
        match character {
            '\\' | '"' | '`' | '$' => {
                quoted.push('\\');
                quoted.push(character);
            }
            '%' => quoted.push_str("%%"),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    // La regola generale delle stringhe vale prima della citazione.
    Ok(quoted.replace('\\', "\\\\"))
}

/// Il percorso che un valore di `Exec` di Totum contiene, se è nella forma
/// esatta in cui viene scritto.
fn program_of_exec(value: &str) -> Option<PathBuf> {
    let mut unescaped = String::with_capacity(value.len());
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        match character {
            // Delle sequenze della regola generale una sola è di Totum.
            '\\' => match characters.next() {
                Some('\\') => unescaped.push('\\'),
                _ => return None,
            },
            other => unescaped.push(other),
        }
    }
    let inner = unescaped.strip_prefix('"')?.strip_suffix('"')?;
    let mut text = String::with_capacity(inner.len());
    let mut characters = inner.chars();
    while let Some(character) = characters.next() {
        match character {
            '\\' => match characters.next() {
                Some(escaped @ ('\\' | '"' | '`' | '$')) => text.push(escaped),
                _ => return None,
            },
            '%' => match characters.next() {
                Some('%') => text.push('%'),
                _ => return None,
            },
            other => text.push(other),
        }
    }
    let path = PathBuf::from(text);
    program_text(&path).ok()?;
    (exec_value(&path).ok()?.as_str() == value).then_some(path)
}

/// Il percorso dell'eseguibile come testo registrabile: assoluto, non la
/// radice, senza `.` o `..` e senza separatore finale, UTF-8 e senza caratteri
/// di controllo — le stesse regole del percorso del daemon.
fn program_text(path: &Path) -> Result<String, Error> {
    let invalid = |detail: &str| Error::Program {
        path: path.to_path_buf(),
        detail: detail.to_owned(),
    };
    let text = path
        .to_str()
        .ok_or_else(|| invalid("il percorso non è UTF-8"))?;
    if !path.is_absolute() {
        return Err(invalid("il percorso deve essere assoluto"));
    }
    if text.ends_with('/') {
        return Err(invalid("il percorso termina con un separatore"));
    }
    if text.split('/').any(|part| part == "." || part == "..") {
        return Err(invalid("il percorso non può contenere '.' o '..'"));
    }
    if text.chars().any(char::is_control) {
        return Err(invalid("il percorso contiene caratteri di controllo"));
    }
    if path
        .components()
        .all(|component| matches!(component, Component::RootDir))
    {
        return Err(invalid("il percorso non può essere la radice"));
    }
    Ok(text.to_owned())
}

/// Il valore di `Exec` e la presenza della riga di Totum nel gruppo
/// `Desktop Entry`: le altre righe — un ambiente che scrive le proprie — non
/// contano.
fn entry_of(text: &str) -> (Option<&str>, bool) {
    let mut in_group = false;
    let mut exec = None;
    let mut owned = false;
    for line in text.lines() {
        if line.starts_with('[') {
            in_group = line == "[Desktop Entry]";
        } else if in_group {
            if exec.is_none()
                && let Some(value) = line.strip_prefix("Exec=")
            {
                exec = Some(value);
            }
            owned |= line == OWNED;
        }
    }
    (exec, owned)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use crate::autostart::{Error, Part, Registration};

    static NEXT: AtomicU32 = AtomicU32::new(0);

    /// Una cartella di prova univoca, mai la configurazione reale.
    fn scratch() -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "totum-desktop-autostart-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("cartella di prova");
        directory
    }

    fn registration(scratch: &Path, executable: &str) -> DesktopFile {
        DesktopFile::new(scratch.join("config/autostart"), Path::new(executable))
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path)
            .expect("metadati")
            .permissions()
            .mode()
            & 0o777
    }

    fn names(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .expect("cartella")
            .map(|entry| {
                entry
                    .expect("voce")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_document_is_written_owned_and_recognized() {
        let scratch = scratch();
        let executable = Path::new("/opt/Totum/totum-desktop");
        let file = registration(&scratch, executable.to_str().expect("testo"));
        let path = scratch.join("config/autostart").join(FILE_NAME);

        // Senza la cartella lo stato è assente e nulla viene creato.
        assert_eq!(file.status().expect("stato"), Part::Absent);
        assert!(!scratch.join("config").exists());

        file.install().expect("registrazione");
        assert_eq!(
            std::fs::read_to_string(&path).expect("documento"),
            "[Desktop Entry]\nType=Application\nName=Totum\nExec=\"/opt/Totum/totum-desktop\"\n\
             X-Totum-Owned=true\n"
        );
        assert_eq!(
            mode(&path),
            0o600,
            "il file si legge e si scrive soltanto dall'account"
        );
        assert_eq!(
            file.status().expect("stato"),
            Part::Registered {
                program: executable.to_path_buf()
            }
        );
        // Soltanto il file resta nella cartella: nessun temporaneo.
        assert_eq!(
            names(&scratch.join("config/autostart")),
            [FILE_NAME.to_owned()]
        );

        // Ripeterlo non cambia nulla.
        let before = std::fs::read(&path).expect("documento");
        file.install().expect("seconda registrazione");
        assert_eq!(std::fs::read(&path).expect("documento"), before);
        assert_eq!(
            names(&scratch.join("config/autostart")),
            [FILE_NAME.to_owned()]
        );

        // L'applicazione spostata: il file di Totum è sostituito.
        let moved = registration(&scratch, "/opt/Altro/totum-desktop");
        moved.install().expect("sostituzione");
        assert!(
            std::fs::read_to_string(&path)
                .expect("documento")
                .contains("/opt/Altro/")
        );
        assert_eq!(
            file.status().expect("stato"),
            Part::Registered {
                program: PathBuf::from("/opt/Altro/totum-desktop")
            }
        );

        // La rimozione toglie il file e la cartella resta; ripeterla è un
        // successo senza modifiche.
        moved.remove().expect("rimozione");
        assert!(!path.exists());
        assert_eq!(file.status().expect("stato"), Part::Absent);
        file.remove().expect("seconda rimozione");

        std::fs::remove_dir_all(&scratch).ok();
    }

    #[test]
    fn exec_follows_the_desktop_entry_specification() {
        // Il percorso e il valore di `Exec` nel file. Le protezioni della
        // citazione raddoppiano la barra rovesciata della regola generale
        // delle stringhe: nel file ogni protezione comincia con due barre.
        for (text, exec) in [
            (r"/opt/Totum/totum-desktop", r#""/opt/Totum/totum-desktop""#),
            (
                r"/opt/Totum Desktop/totum-desktop",
                r#""/opt/Totum Desktop/totum-desktop""#,
            ),
            (r"/home/a/100%/totum", r#""/home/a/100%%/totum""#),
            (r"/home/a/My $HOME/totum", r#""/home/a/My \\$HOME/totum""#),
            (r"/home/a/b\c/totum", r#""/home/a/b\\\\c/totum""#),
            (r#"/home/a/`x`/totum"#, r#""/home/a/\\`x\\`/totum""#),
            (r#"/home/a/d"e/totum"#, r##""/home/a/d\\"e/totum""##),
            ("/home/a/dæmon/totum", "\"/home/a/dæmon/totum\""),
            (
                "/home/a/'~|&;*?#()<>/totum",
                "\"/home/a/'~|&;*?#()<>/totum\"",
            ),
        ] {
            let value = exec_value(Path::new(text)).expect("codificato");
            assert_eq!(value, exec, "{text}");
            assert_eq!(program_of_exec(&value), Some(PathBuf::from(text)), "{text}");
        }

        // Non si registrano: un percorso relativo, la radice, `.` o `..`, un
        // separatore finale, caratteri di controllo, testo non UTF-8.
        for text in [
            "totum-desktop",
            "/",
            "/opt/../totum",
            "/opt/./totum",
            "/opt/",
            "/opt/\n",
        ] {
            let error = exec_value(Path::new(text)).expect_err("non registrabile");
            assert!(
                matches!(&error, Error::Program { path, .. } if *path == Path::new(text)),
                "{text:?}: {error:?}"
            );
            assert_eq!(error.kind(), crate::daemon::ErrorKind::Autostart);
        }
        let foreign = Path::new("/opt").join(OsString::from_vec(vec![0xff]));
        assert!(exec_value(&foreign).is_err());

        // Forme che non sono di Totum: virgolette mancanti o non bilanciate,
        // un secondo argomento, un codice di campo, una sequenza ignota, una
        // protezione scritta una volta sola.
        for value in [
            "/opt/Totum/totum-desktop",
            "\"/opt/Totum/totum-desktop",
            "/opt/Totum/totum-desktop\"",
            "\"/opt/Totum/totum-desktop\" --flag",
            "\"/opt/%f\"",
            "\"/opt/100%/totum\"",
            "\"/opt/\\totum\"",
            "\"/opt/a\\sb\"",
            "\"/opt/b\\\\c/totum\"",
            "\"\"",
            "\"relative\"",
        ] {
            assert_eq!(program_of_exec(value), None, "{value:?}");
        }
        assert_eq!(
            program_of_exec("\"/opt/Totum/totum-desktop\""),
            Some(PathBuf::from("/opt/Totum/totum-desktop"))
        );
    }

    #[test]
    fn the_registration_of_this_account_stays_under_the_configuration() {
        // Soltanto il percorso: nessun file si tocca e la cartella non si
        // crea. Su questo sistema `HOME` è quella dell'account che prova.
        let registration = DesktopFile::current(Path::new("/opt/Totum/totum-desktop"))
            .expect("la configurazione dell'account si risolve");
        assert!(registration.directory.ends_with("autostart"));
        assert_eq!(
            registration.executable,
            PathBuf::from("/opt/Totum/totum-desktop")
        );
        assert!(registration.path().ends_with(FILE_NAME));
    }

    #[test]
    fn the_directory_follows_xdg_config_home_then_the_home() {
        let absolute = |text: &str| Some(OsString::from(text));
        // La variabile, se è assoluta, vince.
        assert_eq!(
            directory_of(absolute("/cfg"), absolute("/home/a")).expect("cartella"),
            PathBuf::from("/cfg/autostart")
        );
        // Vuota vale come assente.
        assert_eq!(
            directory_of(absolute(""), absolute("/home/a")).expect("cartella"),
            PathBuf::from("/home/a/.config/autostart")
        );
        assert_eq!(
            directory_of(None, absolute("/home/a")).expect("cartella"),
            PathBuf::from("/home/a/.config/autostart")
        );
        // Una variabile non assoluta, o la casa assente, sono un errore.
        for (config_home, home, variable) in [
            (absolute("cfg"), absolute("/home/a"), "XDG_CONFIG_HOME"),
            (None, absolute("a"), "HOME"),
            (None, None, "HOME"),
        ] {
            let error = directory_of(config_home, home).expect_err("rifiutato");
            assert!(
                matches!(&error, Error::Environment { variable: found, .. } if *found == variable),
                "{error:?}"
            );
            assert_eq!(error.kind(), crate::daemon::ErrorKind::Autostart);
        }
    }

    /// Lo stato di un oggetto che occupa il posto del file senza essere una
    /// registrazione di Totum: incompatibile, con il file e la diagnosi.
    fn incompatible(file: &DesktopFile, diagnosis: &str) {
        let Part::Incompatible { detail } = file.status().expect("stato letto") else {
            panic!(
                "un oggetto non riconosciuto non è una registrazione: {:?}",
                file.status()
            );
        };
        assert!(detail.contains(FILE_NAME), "{detail}");
        assert!(detail.contains(diagnosis), "{detail}");
    }

    #[test]
    fn a_file_not_written_by_totum_is_never_touched() {
        let scratch = scratch();
        let file = registration(&scratch, "/opt/Totum/totum-desktop");
        let path = scratch.join("config/autostart").join(FILE_NAME);
        std::fs::create_dir_all(path.parent().expect("cartella")).expect("cartella");

        // Un file con lo stesso nome scritto da un altro: manca la riga. Non
        // è una registrazione, e cambiarla è rifiutato.
        let foreign = "[Desktop Entry]\nType=Application\nName=Totum\nExec=/usr/bin/other\n";
        std::fs::write(&path, foreign).expect("file estraneo");
        incompatible(&file, "manca la riga");
        let refused = file.install().expect_err("non si sovrascrive");
        assert!(matches!(&refused, Error::Foreign { path: found, .. } if *found == path));
        assert_eq!(refused.kind(), crate::daemon::ErrorKind::AutostartForeign);
        assert!(file.remove().is_err(), "non si rimuove");
        assert_eq!(std::fs::read_to_string(&path).expect("file"), foreign);

        // La riga di Totum c'è ma `Exec` non si legge: non è una registrazione
        // riconosciuta e resta com'è.
        std::fs::write(
            &path,
            "[Desktop Entry]\nExec=/opt/x --flag\nX-Totum-Owned=true\n",
        )
        .expect("file non riconosciuto");
        incompatible(&file, "Exec non riconosciuto");
        assert!(file.install().is_err());
        assert!(file.remove().is_err());
        assert!(
            std::fs::read_to_string(&path)
                .expect("file")
                .contains("--flag")
        );

        // La riga in un altro gruppo, o il gruppo sbagliato, non bastano.
        for document in [
            "[Desktop Action x]\nExec=\"/opt/Totum/totum-desktop\"\nX-Totum-Owned=true\n",
            "[Altra]\nExec=\"/opt/Totum/totum-desktop\"\nX-Totum-Owned=true\n",
            "Exec=\"/opt/Totum/totum-desktop\"\nX-Totum-Owned=true\n",
        ] {
            std::fs::write(&path, document).expect("file estraneo");
            incompatible(&file, "manca la riga");
        }

        // Un contenuto che non è testo, o troppo grande.
        std::fs::write(&path, [0xff, 0xfe, 0xfd]).expect("byte");
        incompatible(&file, "non UTF-8");
        std::fs::write(&path, vec![b'#'; MAX_BYTES as usize + 1]).expect("grande");
        incompatible(&file, "più grande di");

        // Un collegamento al posto del file: non si segue e non si tocca.
        std::fs::remove_file(&path).expect("via");
        let elsewhere = scratch.join("altrove.desktop");
        std::fs::write(
            &elsewhere,
            document(Path::new("/opt/Totum/totum-desktop")).expect("doc"),
        )
        .expect("bersaglio");
        symlink(&elsewhere, &path).expect("collegamento");
        incompatible(&file, "un altro oggetto");
        assert!(file.install().is_err());
        assert!(file.remove().is_err());
        assert!(
            path.symlink_metadata()
                .expect("voce")
                .file_type()
                .is_symlink()
        );
        assert!(elsewhere.is_file());

        // Una cartella al posto del file.
        std::fs::remove_file(&path).expect("via");
        std::fs::create_dir(&path).expect("cartella");
        incompatible(&file, "un altro oggetto");
        assert!(file.remove().is_err());
        assert!(path.is_dir());

        std::fs::remove_dir_all(&scratch).ok();
    }

    #[test]
    fn extra_lines_of_the_environment_do_not_break_recognition() {
        let scratch = scratch();
        let file = registration(&scratch, "/opt/Totum/totum-desktop");
        let path = scratch.join("config/autostart").join(FILE_NAME);
        file.install().expect("registrazione");
        // Un ambiente che scrive le proprie righe nel file di Totum: resta di
        // Totum, e si può anche togliere.
        let mut text = std::fs::read_to_string(&path).expect("documento");
        text.push_str("X-GNOME-Autostart-enabled=true\n");
        std::fs::write(&path, &text).expect("righe in più");
        assert_eq!(
            file.status().expect("stato"),
            Part::Registered {
                program: PathBuf::from("/opt/Totum/totum-desktop")
            }
        );
        // Il gruppo cambia sotto le righe di Totum: non valgono più.
        std::fs::write(
            &path,
            "[Desktop Entry]\n[Altro]\nExec=\"/opt/Totum/totum-desktop\"\nX-Totum-Owned=true\n",
        )
        .expect("altro gruppo");
        incompatible(&file, "manca la riga");

        std::fs::remove_dir_all(&scratch).ok();
    }
}
