//! Estensione di Gemini CLI con gli hook di Totum (AD-057): la cartella che
//! `gemini extensions link <dir>` collega.
//!
//! [`compose`] scrive nella cartella data due documenti:
//!
//! - `gemini-extension.json`, con `name: "totum"`, la versione del crate e la
//!   descrizione: Gemini CLI esige `name` e `version`, e nel nome ammette
//!   soltanto lettere, cifre e trattini;
//! - `hooks/hooks.json`, con un gruppo per ciascuno degli eventi della
//!   specifica («Dai segnali agli stati»): `BeforeModel` non vi compare
//!   perché non serve, e ogni gruppo ha un solo hook di `type: "command"`,
//!   con `name: "totum"` e `timeout: 2000`.
//!
//! Il comando dell'hook è `'<eseguibile>' --socket '<socket>'`: Gemini CLI
//! lo esegue con `/bin/sh -c`, quindi i due percorsi assoluti sono quotati
//! con apici singoli, in cui spazi, `$` e ogni altro carattere speciale
//! della shell sono letterali. Due sostituzioni avvengono però **prima** della
//! shell, sul testo del comando, e non hanno un escape: `${...}` viene
//! ricolmato con le variabili dell'estensione e `$GEMINI_PROJECT_DIR` o
//! `$CLAUDE_PROJECT_DIR` con la directory di lavoro. Un percorso che contiene
//! una di queste sequenze non è rappresentabile e [`compose`] lo rifiuta.
//!
//! File e cartelle hanno le protezioni dell'account: cartelle 0700, file
//! 0600, scritti in un temporaneo dello stesso formato e poi sostituiti con
//! `rename`, così un lettore non vede mai un documento a metà. Gli hook di
//! un'estensione vengono eseguiti soltanto con `tools.enableHooks: true`
//! nelle impostazioni di Gemini CLI.
//!
//! L'installazione — `gemini extensions link <dir>` e il consenso agli hook —
//! resta un passo successivo, come per il plugin di Claude Code (AD-054).

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use crate::hook;
use crate::native;

/// Nome dell'estensione e degli hook, presso Gemini CLI.
pub const NAME: &str = "totum";

/// Tempo concesso da Gemini CLI a ogni hook, in millisecondi: l'hook termina
/// entro 1 s anche nel caso peggiore.
const TIMEOUT_MS: u32 = 2000;

/// Gli eventi registrati. `BeforeModel` non è registrato: `BeforeAgent` dice
/// già che il turno è iniziato e un hook in più rallenterebbe Gemini CLI a
/// ogni richiesta al modello.
const EVENTS: [&str; 7] = [
    hook::SESSION_START,
    hook::BEFORE_AGENT,
    hook::BEFORE_TOOL,
    hook::AFTER_TOOL,
    hook::NOTIFICATION,
    hook::AFTER_AGENT,
    hook::SESSION_END,
];

const MANIFEST_FILE: &str = "gemini-extension.json";
const HOOKS_DIR: &str = "hooks";
const HOOKS_FILE: &str = "hooks.json";

/// Sequenze che Gemini CLI sostituisce nel testo del comando dell'hook,
/// prima di passarlo alla shell, e che non hanno un escape.
const SUBSTITUTED: [&str; 3] = ["${", "$GEMINI_PROJECT_DIR", "$CLAUDE_PROJECT_DIR"];

/// Contatore dei temporanei di questo processo, perché due scritture non si
/// sovrascrivano a vicenda.
static TEMPORARIES: AtomicU64 = AtomicU64::new(0);

const MANIFEST_DESCRIPTION: &str = "Totum: lo stato minimo delle sessioni di Gemini CLI avviate \
nel terminale. Gli hook dicono a Totum soltanto se una sessione lavora, chiede un'autorizzazione, \
attende l'utente o è finita, senza alcun contenuto, e non decidono nulla.";
const HOOKS_DESCRIPTION: &str = "Hook di Totum: osservazione asincrona delle sessioni avviate \
nel terminale. Ogni hook inoltra a Totum uno stato minimo, risponde {} e non decide nulla.";

/// Compone la cartella dell'estensione in `dir`, che viene creata se manca,
/// con l'eseguibile dell'hook e il socket dell'adapter indicati.
///
/// `Err` con il motivo — redatto: nomi e sequenze, mai il contenuto dei
/// documenti — se un percorso non è assoluto, contiene una sequenza che
/// Gemini CLI sostituisce, o se la cartella data non si può preparare. Una
/// seconda chiamata con gli stessi argomenti riscrive gli stessi documenti.
pub fn compose(dir: &Path, hook_binary: &Path, socket: &Path) -> Result<(), String> {
    let hook_binary = check_path("l'eseguibile dell'hook", hook_binary)?;
    let socket = check_path("il socket degli hook", socket)?;
    let command = format!(
        "{} {} {}",
        quote(hook_binary),
        hook::SOCKET_FLAG,
        quote(socket)
    );
    prepare_directory(dir)?;
    let manifest = serde_json::to_string_pretty(&Manifest {
        name: NAME,
        version: env!("CARGO_PKG_VERSION"),
        description: MANIFEST_DESCRIPTION,
    })
    .map_err(|error| format!("il manifesto dell'estensione non si codifica: {error}"))?;
    replace(&dir.join(MANIFEST_FILE), manifest.as_bytes())?;
    let hooks_dir = dir.join(HOOKS_DIR);
    prepare_directory(&hooks_dir)?;
    let groups: BTreeMap<&str, Group> = EVENTS
        .iter()
        .map(|event| {
            (
                *event,
                Group {
                    hooks: [HookConfig {
                        name: NAME,
                        r#type: "command",
                        command: command.clone(),
                        timeout: TIMEOUT_MS,
                    }],
                },
            )
        })
        .collect();
    let hooks = serde_json::to_string_pretty(&HooksFile {
        description: HOOKS_DESCRIPTION,
        hooks: groups,
    })
    .map_err(|error| format!("gli hook dell'estensione non si codificano: {error}"))?;
    replace(&hooks_dir.join(HOOKS_FILE), hooks.as_bytes())
}

/// `gemini-extension.json`.
#[derive(Serialize)]
struct Manifest {
    name: &'static str,
    version: &'static str,
    description: &'static str,
}

/// `hooks/hooks.json`: la proprietà `hooks` deve essere un oggetto, con un
/// elenco di gruppi per ogni evento.
#[derive(Serialize)]
struct HooksFile {
    description: &'static str,
    hooks: BTreeMap<&'static str, Group>,
}

/// Un gruppo di hook per un evento.
#[derive(Serialize)]
struct Group {
    hooks: [HookConfig; 1],
}

/// Un hook da eseguire: il comando, il suo nome e la sua scadenza.
#[derive(Serialize)]
struct HookConfig {
    name: &'static str,
    r#type: &'static str,
    command: String,
    timeout: u32,
}

/// Un percorso dell'eseguibile o del socket: assoluto, diverso dalla radice,
/// in UTF-8 e senza le sequenze che Gemini CLI sostituisce. Restituisce il
/// testo del percorso, ormai noto valido.
fn check_path<'a>(label: &str, path: &'a Path) -> Result<&'a str, String> {
    if !path.is_absolute() || path == Path::new("/") {
        return Err(format!("{label} deve essere un percorso assoluto"));
    }
    let Some(text) = path.to_str() else {
        return Err(format!("{label} deve essere in UTF-8"));
    };
    for sequence in SUBSTITUTED {
        if text.contains(sequence) {
            return Err(format!(
                "{label} contiene `{sequence}`, che Gemini CLI sostituisce nel comando \
                 dell'hook: il percorso non è rappresentabile"
            ));
        }
    }
    Ok(text)
}

/// Quota un percorso per la shell di POSIX con apici singoli, l'unico quoting
/// in cui ogni carattere è letterale; un apice singolo si scrive `'\''`.
fn quote(path: &str) -> String {
    let mut quoted = String::with_capacity(path.len() + 2);
    quoted.push('\'');
    for ch in path.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

/// La cartella dell'estensione e quella degli hook: 0700, dell'account
/// corrente, mai un collegamento.
fn prepare_directory(dir: &Path) -> Result<(), String> {
    match fs::symlink_metadata(dir) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(
                    "la cartella dell'estensione non deve essere un collegamento".to_owned(),
                );
            }
            if !metadata.is_dir() {
                return Err("la cartella dell'estensione non è una directory".to_owned());
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .map_err(|error| {
                    format!("creazione della cartella dell'estensione fallita: {error}")
                })?;
        }
        Err(error) => {
            return Err(format!(
                "la cartella dell'estensione non è leggibile: {error}"
            ));
        }
    }
    // La modalità si impone anche su una cartella già presente: il contratto
    // è 0700, qualunque fosse la sua protezione o la umask.
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
        .map_err(|error| format!("protezione della cartella dell'estensione fallita: {error}"))?;
    let metadata = fs::metadata(dir)
        .map_err(|error| format!("la cartella dell'estensione non è leggibile: {error}"))?;
    if metadata.uid() != native::euid() {
        return Err("la cartella dell'estensione non è dell'account corrente".to_owned());
    }
    Ok(())
}

/// Scrive `content` in `path` passando da un temporaneo della stessa
/// directory e sostituendolo con `rename`.
fn replace(path: &Path, content: &[u8]) -> Result<(), String> {
    let name = path
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| "il documento dell'estensione non ha un nome".to_owned())?;
    let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) else {
        return Err("il documento dell'estensione non ha una directory".to_owned());
    };
    let temporary = dir.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        TEMPORARIES.fetch_add(1, Ordering::Relaxed)
    ));
    let written = write_temporary(&temporary, content).and_then(|()| {
        fs::rename(&temporary, path)
            .map_err(|error| format!("sostituzione di {name} fallita: {error}"))
    });
    if let Err(error) = written {
        // Un temporaneo rimasto non è un documento dell'estensione: si
        // rimuove.
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    // La voce di directory si rende durevole quando si può: un errore qui non
    // annulla una sostituzione già avvenuta.
    if let Ok(handle) = fs::File::open(dir) {
        let _ = handle.sync_all();
    }
    Ok(())
}

fn write_temporary(temporary: &Path, content: &[u8]) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(temporary)
        .map_err(|error| format!("creazione di un temporaneo dell'estensione fallita: {error}"))?;
    // La modalità si impone dopo la creazione: una umask restrittiva non
    // deve lasciare un documento che l'account non può riscrivere.
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .and_then(|()| file.write_all(content))
        .and_then(|()| file.sync_all())
        .map_err(|error| format!("scrittura di un temporaneo dell'estensione fallita: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;

    /// Contatore delle radici di prova: i test girano in parallelo nello
    /// stesso processo e l'orologio, che su macOS avanza a microsecondi, da
    /// solo non distingue due nomi.
    static ROOTS: AtomicU64 = AtomicU64::new(0);

    fn temp_root() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "totum-acp-ext-{}-{}-{}",
            std::process::id(),
            ROOTS.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or_default()
        ));
        fs::create_dir_all(&dir).expect("directory di prova");
        dir
    }

    fn mode_of(path: &Path) -> u32 {
        fs::symlink_metadata(path).expect("metadati").mode() & 0o777
    }

    fn document(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).expect("documento")).expect("json valido")
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("elenco")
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
    fn compose_writes_the_manifest_and_one_group_per_event() {
        let root = temp_root();
        let dir = root.join("extension").join("totum");
        compose(
            &dir,
            Path::new("/opt/totum/totum-gemini-hook"),
            Path::new("/t/s/h.sock"),
        )
        .expect("composizione");
        // La cartella mancante viene creata, insieme ai padri.
        let manifest = document(&dir.join(MANIFEST_FILE));
        assert_eq!(manifest["name"], NAME);
        assert_eq!(manifest["version"], env!("CARGO_PKG_VERSION"));
        assert!(
            manifest["description"]
                .as_str()
                .is_some_and(|d| !d.is_empty())
        );
        assert_eq!(manifest.as_object().expect("oggetto").len(), 3);
        let hooks = document(&dir.join(HOOKS_DIR).join(HOOKS_FILE));
        let groups = hooks["hooks"].as_object().expect("oggetto `hooks`");
        let mut expected: Vec<&str> = EVENTS.to_vec();
        expected.sort_unstable();
        assert_eq!(
            groups.keys().map(String::as_str).collect::<Vec<_>>(),
            expected
        );
        for event in EVENTS {
            let group = &groups[event];
            // Nessun `matcher`: l'hook vale per ogni occorrenza dell'evento.
            assert_eq!(group.as_object().expect("gruppo").len(), 1, "{event}");
            let entries = group["hooks"].as_array().expect("un elenco");
            assert_eq!(entries.len(), 1, "{event}");
            assert_eq!(entries[0]["type"], "command", "{event}");
            assert_eq!(entries[0]["name"], NAME, "{event}");
            assert_eq!(entries[0]["timeout"], TIMEOUT_MS, "{event}");
            assert_eq!(
                entries[0]["command"], "'/opt/totum/totum-gemini-hook' --socket '/t/s/h.sock'",
                "{event}"
            );
            assert_eq!(entries[0].as_object().expect("hook").len(), 4, "{event}");
        }
        // Cartelle 0700 — anche le intermedie create insieme alla cartella
        // dell'estensione —, file 0600 e nessun temporaneo rimasto.
        assert_eq!(mode_of(&root.join("extension")), 0o700);
        assert_eq!(mode_of(&dir), 0o700);
        assert_eq!(mode_of(&dir.join(HOOKS_DIR)), 0o700);
        assert_eq!(mode_of(&dir.join(MANIFEST_FILE)), 0o600);
        assert_eq!(mode_of(&dir.join(HOOKS_DIR).join(HOOKS_FILE)), 0o600);
        assert_eq!(names(&dir), [MANIFEST_FILE, HOOKS_DIR]);
        assert_eq!(names(&dir.join(HOOKS_DIR)), [HOOKS_FILE]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn paths_with_spaces_dollars_and_quotes_are_quoted_for_the_shell() {
        let root = temp_root();
        let dir = root.join("ext dir");
        let binary = "/opt/totum bin/v$1.0/totum's hook";
        let socket = root.join("sock $dir").join("h'ook.sock");
        compose(&dir, Path::new(binary), &socket).expect("composizione");
        let hooks = document(&dir.join(HOOKS_DIR).join(HOOKS_FILE));
        let command = hooks["hooks"][hook::SESSION_START]["hooks"][0]["command"]
            .as_str()
            .expect("comando");
        assert_eq!(
            command,
            format!(
                "'/opt/totum bin/v$1.0/totum'\\''s hook' --socket '{}/sock $dir/h'\\''ook.sock'",
                root.display()
            )
        );
        // La shell di POSIX divide il comando negli argomenti attesi: sono
        // tre, e letterali.
        let probe = format!("printf '%s\\n' {}", command);
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", &probe])
            .output()
            .expect("sh");
        assert!(out.status.success(), "{:?}", out.stderr);
        let lines: Vec<&str> = std::str::from_utf8(&out.stdout)
            .expect("utf-8")
            .lines()
            .collect();
        assert_eq!(
            lines,
            [binary, hook::SOCKET_FLAG, socket.to_str().expect("utf-8"),]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn substitutions_relative_root_and_non_utf8_paths_are_refused() {
        let root = temp_root();
        let dir = root.join("ext");
        let good = Path::new("/opt/totum/totum-gemini-hook");
        let socket = Path::new("/t/s/h.sock");
        let cases: [(&str, &Path, &Path); 9] = [
            ("relativo", Path::new("totum-gemini-hook"), socket),
            ("vuoto", Path::new(""), socket),
            ("radice", Path::new("/"), socket),
            ("socket relativo", good, Path::new("h.sock")),
            ("socket radice", good, Path::new("/")),
            ("variabile", Path::new("/opt/${extensionPath}/hook"), socket),
            (
                "directory di progetto",
                good,
                Path::new("/t/$GEMINI_PROJECT_DIR/h.sock"),
            ),
            ("alias", Path::new("/t/$CLAUDE_PROJECT_DIR/hook"), socket),
            (
                "non UTF-8",
                Path::new(OsStr::from_bytes(b"/opt/totum\xff/hook")),
                socket,
            ),
        ];
        for (label, binary, socket) in cases {
            let error = compose(&dir, binary, socket).expect_err(label);
            assert!(!error.is_empty(), "{label}: {error}");
        }
        assert!(!dir.exists(), "un rifiuto non lascia nulla");
        // Un `$` che non apre una sostituzione è ammesso.
        compose(
            &dir,
            Path::new("/opt/$hook/totum-gemini-hook"),
            Path::new("/t/$s/h.sock"),
        )
        .expect("composizione");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_second_compose_rewrites_the_same_documents_and_leaves_no_temporary() {
        let root = temp_root();
        let dir = root.join("ext");
        compose(&dir, Path::new("/a/hook"), Path::new("/a/h.sock")).expect("prima");
        let first = fs::read_to_string(dir.join(MANIFEST_FILE)).expect("manifesto");
        // Un documento precedente, anche estraneo, viene sostituito; una
        // cartella aperta viene chiusa.
        fs::write(dir.join(HOOKS_DIR).join(HOOKS_FILE), "foreign").expect("file");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).expect("0755");
        compose(&dir, Path::new("/b/hook"), Path::new("/b/h.sock")).expect("seconda");
        assert_eq!(
            fs::read_to_string(dir.join(MANIFEST_FILE)).expect("manifesto"),
            first
        );
        let hooks = document(&dir.join(HOOKS_DIR).join(HOOKS_FILE));
        assert_eq!(
            hooks["hooks"][hook::BEFORE_TOOL]["hooks"][0]["command"],
            "'/b/hook' --socket '/b/h.sock'"
        );
        assert_eq!(mode_of(&dir), 0o700);
        assert_eq!(mode_of(&dir.join(HOOKS_DIR).join(HOOKS_FILE)), 0o600);
        assert_eq!(names(&dir.join(HOOKS_DIR)), [HOOKS_FILE]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_folder_that_is_a_symlink_or_a_file_is_refused_and_untouched() {
        let root = temp_root();
        let elsewhere = root.join("elsewhere");
        fs::create_dir(&elsewhere).expect("directory");
        fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o755)).expect("0755");
        std::os::unix::fs::symlink(&elsewhere, root.join("link")).expect("collegamento");
        let error = compose(
            &root.join("link"),
            Path::new("/a/hook"),
            Path::new("/a/h.sock"),
        )
        .expect_err("collegamento");
        assert!(error.contains("collegamento"), "{error}");
        // La cartella bersaglio non è stata toccata.
        assert_eq!(mode_of(&elsewhere), 0o755);
        assert!(names(&elsewhere).is_empty());
        let file = root.join("file");
        fs::write(&file, "keep").expect("file");
        let error = compose(&file, Path::new("/a/hook"), Path::new("/a/h.sock")).expect_err("file");
        assert!(error.contains("directory"), "{error}");
        assert_eq!(fs::read_to_string(&file).expect("intatto"), "keep");
        let _ = fs::remove_dir_all(&root);
    }
}
