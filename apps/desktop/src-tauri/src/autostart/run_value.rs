//! La registrazione dell'applicazione su Windows: il valore `Totum` della
//! chiave `Run` dell'utente (DA5).
//!
//! È la stessa chiave del daemon —
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` — con un nome
//! distinto: il daemon è `app.homun.totum.daemon`, l'applicazione `Totum`. Il
//! valore è `REG_SZ` e contiene soltanto il percorso dell'eseguibile
//! dell'applicazione, sempre fra virgolette doppie e senza argomenti: è la
//! forma che il parser dei programmi C riconosce come un unico argomento, con
//! gli spazi del percorso al sicuro. La scrittura avviene in
//! `HKEY_CURRENT_USER` e non richiede elevazione.
//!
//! La proprietà si riconosce dal contenuto, con la stessa politica del valore
//! del daemon: un valore che non è `REG_SZ`, o che non è un percorso assoluto
//! fra virgolette nella forma canonica, non è una registrazione di Totum e non
//! viene sovrascritto né rimosso; uno di Totum che punta a un eseguibile
//! diverso è sostituito.
//!
//! La codifica e la lettura del valore sono pure e provate su ogni sistema; il
//! registro si tocca soltanto su Windows e le prove lo fanno in una
//! sottochiave isolata, mai nella chiave `Run` reale.

use std::path::{Path, PathBuf};

use super::Error;

/// Il percorso della chiave `Run` dell'utente: la stessa del daemon.
const KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

/// Nome del valore, distinto da quello del daemon.
const VALUE_NAME: &str = "Totum";

/// Lunghezza massima documentata di una riga di comando.
const MAX_COMMAND_LINE: usize = 260;

/// Il testo del valore per il percorso dell'eseguibile: sempre fra virgolette.
fn command(program: &Path) -> Result<String, Error> {
    let text = windows_text(program)?;
    if text.contains('"') {
        return Err(unrepresentable(
            program,
            "un nome di file Windows non può contenere una virgoletta doppia",
        ));
    }
    let value = format!("\"{text}\"");
    if value.encode_utf16().count() > MAX_COMMAND_LINE {
        return Err(unrepresentable(
            program,
            format!("la riga di comando supera {MAX_COMMAND_LINE} caratteri UTF-16"),
        ));
    }
    Ok(value)
}

/// Il percorso che un valore di Totum contiene, se è nella forma esatta in cui
/// viene scritto.
///
/// Un argomento in più, una virgoletta non bilanciata, un percorso relativo o
/// una forma diversa da quella canonica non sono riconosciuti.
fn parse_owned(value: &str) -> Option<PathBuf> {
    let text = value.strip_prefix('"')?.strip_suffix('"')?;
    if text.is_empty() || text.contains('"') {
        return None;
    }
    let path = PathBuf::from(text);
    windows_text(&path).ok()?;
    (command(&path).ok()?.as_str() == value).then_some(path)
}

/// Il percorso come testo di Windows, valido anche quando il codice gira su
/// un altro sistema: non usa `Path::is_absolute`, che dipende dal sistema
/// ospite. Le regole sono quelle del valore del daemon.
fn windows_text(path: &Path) -> Result<String, Error> {
    let text = path
        .to_str()
        .ok_or_else(|| unrepresentable(path, "il percorso non è UTF-8"))?;
    if !is_absolute_windows(text) {
        return Err(invalid(
            path,
            "il percorso deve essere assoluto (unità o UNC)",
        ));
    }
    if text.ends_with('/') || text.ends_with('\\') {
        return Err(invalid(path, "il percorso termina con un separatore"));
    }
    if text
        .split(['/', '\\'])
        .any(|part| part == "." || part == "..")
    {
        return Err(invalid(path, "il percorso non può contenere '.' o '..'"));
    }
    if text.chars().any(char::is_control) {
        return Err(unrepresentable(
            path,
            "il percorso contiene caratteri di controllo",
        ));
    }
    Ok(text.to_owned())
}

fn is_absolute_windows(text: &str) -> bool {
    let bytes = text.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    drive || text.starts_with("\\\\")
}

fn invalid(path: &Path, detail: &str) -> Error {
    Error::Program {
        path: path.to_path_buf(),
        detail: detail.to_owned(),
    }
}

fn unrepresentable(path: &Path, detail: impl Into<String>) -> Error {
    Error::Program {
        path: path.to_path_buf(),
        detail: detail.into(),
    }
}

/// Il valore nel registro: `windows-sys`, con le stesse chiamate del valore
/// del daemon nella libreria.
#[cfg(windows)]
mod registry {
    use std::io;
    use std::path::{Path, PathBuf};
    use std::ptr;

    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
        REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW,
    };

    use super::{VALUE_NAME, command, parse_owned};
    use crate::autostart::{Error, Part, Registration};

    /// La registrazione dell'applicazione nel valore `Totum` di una chiave.
    pub(crate) struct RunValue {
        /// Il percorso della chiave: quello di produzione, oppure una
        /// sottochiave isolata nelle prove.
        key_path: String,
        executable: PathBuf,
    }

    impl RunValue {
        /// La registrazione nella chiave `Run` dell'utente.
        pub(crate) fn production(executable: &Path) -> Self {
            Self::new(super::KEY_PATH, executable)
        }

        /// La registrazione in una chiave isolata: solo per le prove, che non
        /// toccano mai la chiave `Run` reale. Non esiste un'opzione, una
        /// variabile o un bypass del percorso di produzione.
        #[cfg(test)]
        pub(super) fn isolated(key_path: &str, executable: &Path) -> Self {
            Self::new(key_path, executable)
        }

        fn new(key_path: &str, executable: &Path) -> Self {
            Self {
                key_path: key_path.to_owned(),
                executable: executable.to_path_buf(),
            }
        }

        /// La chiave con l'accesso dato, se c'è; con `create` la chiave
        /// mancante è creata.
        fn open(&self, access: u32, create: bool) -> Result<Option<Key>, Error> {
            let subkey = wide(&self.key_path);
            let mut handle: HKEY = ptr::null_mut();
            // SAFETY: i percorsi sono terminati da NUL e l'handle di
            // destinazione è valido per la durata della chiamata.
            let status = unsafe {
                if create {
                    RegCreateKeyExW(
                        HKEY_CURRENT_USER,
                        subkey.as_ptr(),
                        0,
                        ptr::null(),
                        REG_OPTION_NON_VOLATILE,
                        access,
                        ptr::null(),
                        &mut handle,
                        ptr::null_mut(),
                    )
                } else {
                    RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, access, &mut handle)
                }
            };
            match status {
                ERROR_SUCCESS => Ok(Some(Key(handle))),
                ERROR_FILE_NOT_FOUND => Ok(None),
                other => Err(self.registry_error(other)),
            }
        }

        /// Il valore com'è ora: manca, è di Totum, oppure non si riconosce.
        fn read(&self) -> Result<Stored, Error> {
            let Some(key) = self.open(KEY_READ | KEY_SET_VALUE, false)? else {
                return Ok(Stored::Absent);
            };
            let Some(stored) = query(&key, &self.path())? else {
                return Ok(Stored::Absent);
            };
            if stored.kind != REG_SZ {
                return Ok(Stored::Foreign {
                    detail: format!("atteso REG_SZ, trovato il tipo {}", stored.kind),
                });
            }
            let Some(text) = stored.text else {
                return Ok(Stored::Foreign {
                    detail: "contenuto non leggibile come UTF-16".to_owned(),
                });
            };
            match parse_owned(&text) {
                Some(program) => Ok(Stored::Owned { program }),
                None => Ok(Stored::Foreign {
                    detail: "contenuto non riconosciuto come registrazione di Totum".to_owned(),
                }),
            }
        }

        fn path(&self) -> PathBuf {
            PathBuf::from(format!("HKCU\\{}\\{VALUE_NAME}", self.key_path))
        }

        fn registry_error(&self, status: u32) -> Error {
            registry_error(self.path(), status)
        }
    }

    impl Registration for RunValue {
        fn status(&self) -> Result<Part, Error> {
            Ok(match self.read()? {
                Stored::Absent => Part::Absent,
                Stored::Owned { program } => Part::Registered { program },
                Stored::Foreign { detail } => Part::Incompatible {
                    detail: format!("{}: {detail}", self.path().display()),
                },
            })
        }

        fn install(&self) -> Result<(), Error> {
            super::super::refuse_elevated()?;
            // Il comando si compone prima di toccare il registro.
            let command = command(&self.executable)?;
            match self.read()? {
                Stored::Owned { program } if program == self.executable => Ok(()),
                Stored::Owned { .. } | Stored::Absent => {
                    let key = self
                        .open(KEY_READ | KEY_SET_VALUE, true)?
                        .ok_or_else(|| Error::Detail("la chiave non si è creata".to_owned()))?;
                    set_value(&key, &command, &self.path())
                }
                Stored::Foreign { detail } => Err(Error::Foreign {
                    path: self.path(),
                    detail,
                }),
            }
        }

        fn remove(&self) -> Result<(), Error> {
            super::super::refuse_elevated()?;
            let path = self.path();
            match self.read()? {
                Stored::Absent => Ok(()),
                Stored::Owned { .. } => {
                    let key = self
                        .open(KEY_READ | KEY_SET_VALUE, false)?
                        .ok_or_else(|| Error::Detail("la chiave non c'è più".to_owned()))?;
                    delete_value(&key, &path)
                }
                Stored::Foreign { detail } => Err(Error::Foreign { path, detail }),
            }
        }
    }

    enum Stored {
        Absent,
        Owned { program: PathBuf },
        Foreign { detail: String },
    }

    /// Una chiave aperta, chiusa quando non serve più.
    pub(super) struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: l'handle è stato aperto o creato da questo modulo e non
            // è più usato dopo il guard.
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }

    /// Il valore com'è stato letto.
    pub(super) struct StoredValue {
        pub(super) kind: REG_VALUE_TYPE,
        pub(super) text: Option<String>,
    }

    /// Apre la chiave data e la chiude subito: serve a preparare le prove.
    #[cfg(test)]
    pub(super) fn create(key_path: &str) {
        let subkey = wide(key_path);
        let mut handle: HKEY = ptr::null_mut();
        // SAFETY: il percorso è terminato da NUL e l'handle di destinazione è
        // valido per la durata della chiamata.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_SET_VALUE,
                ptr::null(),
                &mut handle,
                ptr::null_mut(),
            )
        };
        assert_eq!(status, ERROR_SUCCESS, "chiave di prova {key_path}");
        // SAFETY: l'handle è quello appena creato e non è più usato.
        unsafe {
            RegCloseKey(handle);
        }
    }

    /// Apre la chiave data in scrittura, per le prove.
    #[cfg(test)]
    pub(super) fn writable(key_path: &str) -> Key {
        let subkey = wide(key_path);
        let mut handle: HKEY = ptr::null_mut();
        // SAFETY: come in `create`.
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_READ | KEY_SET_VALUE,
                &mut handle,
            )
        };
        assert_eq!(status, ERROR_SUCCESS, "chiave di prova {key_path}");
        Key(handle)
    }

    /// Legge il valore `Totum` della chiave: `None` se manca. Il buffer
    /// cresce se il valore cambia nel frattempo, per pochi tentativi.
    pub(super) fn query(key: &Key, path: &Path) -> Result<Option<StoredValue>, Error> {
        let name = wide(VALUE_NAME);
        let mut kind: REG_VALUE_TYPE = 0;
        let mut size = 0u32;
        // SAFETY: la dimensione viene scritta dall'API; nessun buffer è passato.
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                ptr::null(),
                &mut kind,
                ptr::null_mut(),
                &mut size,
            )
        };
        match status {
            ERROR_SUCCESS => {}
            ERROR_FILE_NOT_FOUND => return Ok(None),
            other => return Err(registry_error(path, other)),
        }
        if kind != REG_SZ {
            return Ok(Some(StoredValue { kind, text: None }));
        }

        let mut attempt = 0;
        loop {
            attempt += 1;
            let mut buffer = vec![0u16; (size as usize).div_ceil(2).max(1)];
            let mut used = size;
            // SAFETY: il buffer ha la capacità dichiarata da `size`; l'API
            // scrive al massimo `used` byte e aggiorna `used`.
            let status = unsafe {
                RegQueryValueExW(
                    key.0,
                    name.as_ptr(),
                    ptr::null(),
                    &mut kind,
                    buffer.as_mut_ptr().cast::<u8>(),
                    &mut used,
                )
            };
            match status {
                ERROR_SUCCESS => {
                    if kind != REG_SZ {
                        return Ok(Some(StoredValue { kind, text: None }));
                    }
                    let units = (used as usize) / 2;
                    let mut text = String::from_utf16(&buffer[..units.min(buffer.len())]).ok();
                    if let Some(value) = &mut text {
                        while value.ends_with('\0') {
                            value.pop();
                        }
                    }
                    return Ok(Some(StoredValue { kind, text }));
                }
                ERROR_MORE_DATA if attempt < 3 => {
                    size = used;
                }
                other => return Err(registry_error(path, other)),
            }
        }
    }

    /// Scrive il valore `Totum` della chiave come `REG_SZ`.
    pub(super) fn set_value(key: &Key, command: &str, path: &Path) -> Result<(), Error> {
        let name = wide(VALUE_NAME);
        let data: Vec<u16> = command.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = data
            .len()
            .checked_mul(2)
            .and_then(|size| u32::try_from(size).ok())
            .ok_or_else(|| Error::Detail("il valore Run è troppo grande".to_owned()))?;
        // SAFETY: il buffer è valido e la lunghezza è quella dichiarata.
        let status = unsafe {
            RegSetValueExW(
                key.0,
                name.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr().cast::<u8>(),
                bytes,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(registry_error(path, status));
        }
        Ok(())
    }

    /// Toglie il valore `Totum` dalla chiave.
    fn delete_value(key: &Key, path: &Path) -> Result<(), Error> {
        let name = wide(VALUE_NAME);
        // SAFETY: l'handle e il nome sono validi per la durata della chiamata.
        let status = unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
        if status != ERROR_SUCCESS {
            return Err(registry_error(path, status));
        }
        Ok(())
    }

    /// Il testo in UTF-16 con il terminatore.
    pub(super) fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn registry_error(path: impl Into<PathBuf>, status: u32) -> Error {
        Error::Io {
            path: path.into(),
            source: io::Error::from_raw_os_error(status as i32),
        }
    }
}

#[cfg(windows)]
pub(super) use registry::RunValue;

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{MAX_COMMAND_LINE, command, parse_owned, windows_text};
    use crate::autostart::Error;
    use crate::daemon::ErrorKind;

    #[test]
    fn the_names_are_dedicated_and_distinct_from_the_daemon_s() {
        // La stessa chiave del daemon, un nome diverso: il daemon è
        // `app.homun.totum.daemon`.
        assert_eq!(
            super::KEY_PATH,
            "Software\\Microsoft\\Windows\\CurrentVersion\\Run"
        );
        assert_eq!(super::VALUE_NAME, "Totum");
        assert!(!super::VALUE_NAME.contains('\\'));
        assert_ne!(super::VALUE_NAME, "app.homun.totum.daemon");
    }

    #[test]
    fn the_value_is_the_quoted_executable_path() {
        for text in [
            r"C:\Program Files\Totum\totum-desktop.exe",
            r"C:\Totum\totum-desktop.exe",
            r"C:\Totum dæmon\totum.exe",
            r"C:\100%\totum.exe",
            r"C:\$HOME\totum.exe",
            r"C:\Totum\v1.2\totum.exe",
        ] {
            let value = command(Path::new(text)).expect("codificato");
            assert_eq!(value, format!("\"{text}\""), "{text}");
            assert_eq!(parse_owned(&value), Some(PathBuf::from(text)), "{text}");
        }
    }

    #[test]
    fn the_value_is_always_quoted_and_never_carries_arguments() {
        for foreign in [
            r"C:\Totum\totum.exe",
            r#""C:\Program Files\Totum\totum.exe" --flag"#,
            r#""C:\Totum\totum.exe"#,
            r#""C:\Totum"totum.exe""#,
            r#""relative.exe""#,
            "\"\"",
            "",
        ] {
            assert_eq!(parse_owned(foreign), None, "{foreign}");
        }
    }

    #[test]
    fn paths_that_cannot_be_registered_are_refused_before_the_registry() {
        for text in [
            r#"C:\Totum\"quote"\totum.exe"#,
            "relative.exe",
            r"C:\Totum\..\totum.exe",
            r"C:\Totum\.\totum.exe",
            r"C:\Totum\",
            "C:\\Totum\n\totum.exe",
        ] {
            let error = command(Path::new(text)).expect_err("non registrabile");
            assert!(
                matches!(&error, Error::Program { path, .. } if *path == Path::new(text)),
                "{text:?}: {error:?}"
            );
            assert_eq!(error.kind(), ErrorKind::Autostart);
        }
    }

    #[test]
    fn the_command_line_length_is_enforced_in_utf16_units() {
        let prefix = r"C:\";
        let long = format!("{prefix}{}", "a".repeat(MAX_COMMAND_LINE));
        assert!(command(Path::new(&long)).is_err());
        // Le virgolette contano due unità.
        let fits = format!(
            "{prefix}{}",
            "a".repeat(MAX_COMMAND_LINE - prefix.len() - 2)
        );
        assert_eq!(
            command(Path::new(&fits))
                .expect("entra")
                .encode_utf16()
                .count(),
            MAX_COMMAND_LINE
        );
    }

    #[test]
    fn windows_text_follows_the_windows_rules_on_any_system() {
        assert_eq!(
            windows_text(Path::new(r"\\server\share\totum.exe")).expect("UNC"),
            r"\\server\share\totum.exe"
        );
        assert!(windows_text(Path::new(r"C:/Totum/totum.exe")).is_ok());
        assert!(windows_text(Path::new("/Totum/totum.exe")).is_err());
    }

    /// Le prove del registro vero: soltanto su Windows e soltanto in una
    /// sottochiave isolata, `Software\Homun\Totum\DA5Tests\<pid>-<n>`. La
    /// chiave `Run` reale non viene mai aperta.
    #[cfg(windows)]
    mod windows {
        use std::path::{Path, PathBuf};
        use std::sync::atomic::{AtomicU32, Ordering};

        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteTreeW};

        use super::super::{KEY_PATH, VALUE_NAME, command, registry};
        use crate::autostart::{Error, Part, Registration};
        use crate::daemon::ErrorKind;

        static NEXT: AtomicU32 = AtomicU32::new(0);

        /// La sottochiave univoca della prova, con gli antenati: la chiave
        /// `Run` della prova resta **assente**, così è il backend a crearla.
        struct Isolated {
            root: String,
            key_path: String,
        }

        impl Isolated {
            fn new() -> Self {
                let unique = format!(
                    "{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                );
                let root = format!("Software\\Homun\\Totum\\DA5Tests\\{unique}");
                for ancestor in [
                    "Software\\Homun".to_owned(),
                    "Software\\Homun\\Totum".to_owned(),
                    "Software\\Homun\\Totum\\DA5Tests".to_owned(),
                    root.clone(),
                ] {
                    registry::create(&ancestor);
                }
                let isolated = Self {
                    key_path: format!("{root}\\Run"),
                    root,
                };
                // Non è la chiave reale, e non lo sarà per costruzione.
                assert_ne!(isolated.key_path, KEY_PATH);
                assert!(!isolated.key_path.starts_with("Software\\Microsoft"));
                isolated
            }
        }

        impl Drop for Isolated {
            fn drop(&mut self) {
                let root = registry::wide(&self.root);
                // SAFETY: il percorso è valido e l'albero è quello creato
                // dalla prova; l'errore di pulizia non maschera l'esito.
                unsafe {
                    RegDeleteTreeW(HKEY_CURRENT_USER, root.as_ptr());
                }
            }
        }

        fn value_path(isolated: &Isolated) -> PathBuf {
            PathBuf::from(format!("HKCU\\{}\\{VALUE_NAME}", isolated.key_path))
        }

        fn read(isolated: &Isolated) -> registry::StoredValue {
            let key = registry::writable(&isolated.key_path);
            registry::query(&key, &value_path(isolated))
                .expect("valore letto")
                .expect("il valore c'è")
        }

        #[test]
        fn the_value_is_written_recognized_replaced_and_removed() {
            let isolated = Isolated::new();
            let program = Path::new(r"C:\Program Files\Totum\totum-desktop.exe");
            let registration = registry::RunValue::isolated(&isolated.key_path, program);

            assert_eq!(registration.status().expect("stato"), Part::Absent);
            registration.install().expect("registrazione");
            assert_eq!(
                registration.status().expect("stato"),
                Part::Registered {
                    program: program.to_path_buf()
                }
            );
            let stored = read(&isolated);
            assert_eq!(stored.kind, REG_SZ);
            assert_eq!(
                stored.text.as_deref(),
                Some(command(program).expect("testo").as_str())
            );

            // Ripeterlo non cambia nulla.
            registration.install().expect("seconda registrazione");
            assert_eq!(
                read(&isolated).text.as_deref(),
                Some(command(program).expect("testo").as_str())
            );

            // L'applicazione spostata: il valore di Totum è sostituito.
            let moved = registry::RunValue::isolated(
                &isolated.key_path,
                Path::new(r"C:\Altro\totum-desktop.exe"),
            );
            moved.install().expect("sostituzione");
            assert_eq!(
                registration.status().expect("stato"),
                Part::Registered {
                    program: PathBuf::from(r"C:\Altro\totum-desktop.exe")
                }
            );

            moved.remove().expect("rimozione");
            assert_eq!(registration.status().expect("stato"), Part::Absent);
            registration.remove().expect("seconda rimozione");
        }

        #[test]
        fn a_value_not_written_by_totum_is_never_touched() {
            let isolated = Isolated::new();
            let program = Path::new(r"C:\Totum\totum.exe");
            let registration = registry::RunValue::isolated(&isolated.key_path, program);
            registry::create(&isolated.key_path);
            let key = registry::writable(&isolated.key_path);
            registry::set_value(&key, r#"C:\Other\other.exe --flag"#, &value_path(&isolated))
                .expect("valore estraneo");
            drop(key);

            let refused = registration.status().expect_err("non è di Totum");
            assert!(
                matches!(&refused, Error::Foreign { path, .. } if *path == value_path(&isolated))
            );
            assert_eq!(refused.kind(), ErrorKind::AutostartForeign);
            assert_eq!(
                registration
                    .install()
                    .expect_err("non si sovrascrive")
                    .kind(),
                ErrorKind::AutostartForeign
            );
            assert!(registration.remove().is_err(), "non si rimuove");
            assert_eq!(
                read(&isolated).text,
                Some(r#"C:\Other\other.exe --flag"#.to_owned())
            );
        }
    }
}
