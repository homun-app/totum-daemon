//! Il marketplace locale del plugin di Claude Code (DA4b).
//!
//! L'applicazione compone, nella sua cartella dei dati, un marketplace che
//! Claude Code aggiunge per percorso: il manifest dichiara un solo plugin,
//! `totum`, con sorgente `./totum`. Nella cartella del plugin ci sono il
//! `plugin.json` e l'`hooks.json` del crate dell'adapter — incorporati qui
//! con `include_str!`, così l'applicazione non dipende da quel crate —, una
//! copia eseguibile di `totum-claude-hook` e il file `totum-hook.socket` con il
//! percorso del socket degli hook. L'installazione copia la cartella nella
//! cache dei plugin, file del socket compreso: l'hook lo trova accanto alla
//! radice del plugin.
//!
//! Comporre è idempotente: i file sono riscritti, così un hook o un socket
//! nuovi valgono dal collegamento che li trova. Lo rifà anche l'avvio dopo un
//! aggiornamento dell'applicazione (DA7d), perché Claude Code 2.1.332 legge il
//! plugin di un marketplace a cartella *sul posto*, da qui: una copia nuova
//! dell'hook basta, e i comandi di «Connect» non servono.
//!
//! Il manifest è quello che Claude Code 2.1.332 accetta, verificato dal vivo
//! con una `CLAUDE_CONFIG_DIR` temporanea: `owner` è obbligatorio.

use std::fs;
use std::path::{Path, PathBuf};

/// La cartella del marketplace, in quella dei dati dell'applicazione.
pub const DIRECTORY: &str = "claude-marketplace";

/// Il nome del marketplace, come lo registra Claude Code.
pub const MARKETPLACE_NAME: &str = "totum-local";

/// Il nome del plugin; `totum@totum-local` è il suo identificativo.
pub const PLUGIN_NAME: &str = "totum";

/// L'eseguibile dell'hook, che `hooks.json` aspetta in `bin/` accanto alla
/// radice del plugin.
pub const HOOK_BINARY: &str = "totum-claude-hook";

/// Il file che l'hook legge accanto alla radice del plugin per sapere dove è
/// il socket: è `hook::SOCKET_FILE` dell'adapter di Claude Code, che qui non
/// si può importare senza una dipendenza.
pub const SOCKET_FILE: &str = "totum-hook.socket";

/// Il manifest del marketplace: nome `totum-local`, un solo plugin `totum` con
/// sorgente `./totum`.
pub const MARKETPLACE_MANIFEST: &str = r#"{
  "name": "totum-local",
  "owner": {
    "name": "Totum"
  },
  "plugins": [
    {
      "name": "totum",
      "source": "./totum",
      "description": "Totum: sessions and approvals of Claude Code, on your phone"
    }
  ]
}
"#;

/// Il manifest del plugin, da `crates/totum-adapter-claude-code/plugin`.
const PLUGIN_MANIFEST: &str = include_str!(
    "../../../../../crates/totum-adapter-claude-code/plugin/.claude-plugin/plugin.json"
);

/// Gli hook del plugin, dallo stesso posto.
const HOOKS: &str =
    include_str!("../../../../../crates/totum-adapter-claude-code/plugin/hooks/hooks.json");

/// La cartella del marketplace per questa esecuzione: nella cartella dei dati
/// dell'applicazione; senza, il solo nome, per dirlo.
pub fn directory(data: Option<&Path>) -> PathBuf {
    data.map_or_else(|| PathBuf::from(DIRECTORY), |data| data.join(DIRECTORY))
}

/// I file composti, dentro la cartella del marketplace: il manifest, i due
/// file del plugin, l'hook e il file del socket.
pub fn files(directory: &Path) -> [PathBuf; 5] {
    [
        directory.join(".claude-plugin").join("marketplace.json"),
        directory
            .join(PLUGIN_NAME)
            .join(".claude-plugin")
            .join("plugin.json"),
        directory.join(PLUGIN_NAME).join("hooks").join("hooks.json"),
        hook_binary(directory),
        directory.join(PLUGIN_NAME).join(SOCKET_FILE),
    ]
}

/// L'eseguibile dell'hook nella copia composta: è quello che un aggiornamento
/// rinfresca e che lo stato della copia confronta con quello del pacchetto.
pub(super) fn hook_binary(directory: &Path) -> PathBuf {
    directory.join(PLUGIN_NAME).join("bin").join(HOOK_BINARY)
}

/// Compone il marketplace nella cartella data: il manifest, il plugin con i
/// suoi file, l'hook copiato ed eseguibile e il file del socket con il
/// percorso dato. L'errore è il dettaglio di ciò che non è riuscito.
pub fn compose(directory: &Path, hook_socket: &Path, hook_source: &Path) -> Result<(), String> {
    let plugin = directory.join(PLUGIN_NAME);
    for part in [
        ".claude-plugin",
        "totum/.claude-plugin",
        "totum/hooks",
        "totum/bin",
    ] {
        fs::create_dir_all(directory.join(part))
            .map_err(|error| detail(&directory.join(part), "create", &error))?;
    }
    write(
        &directory.join(".claude-plugin").join("marketplace.json"),
        MARKETPLACE_MANIFEST.as_bytes(),
    )?;
    write(
        &plugin.join(".claude-plugin").join("plugin.json"),
        PLUGIN_MANIFEST.as_bytes(),
    )?;
    write(&plugin.join("hooks").join("hooks.json"), HOOKS.as_bytes())?;

    let hook = hook_binary(directory);
    fs::copy(hook_source, &hook).map_err(|error| detail(&hook, "copy", &error))?;
    make_executable(&hook)?;

    // L'hook legge il file come testo e vuole un percorso assoluto.
    let socket = hook_socket.to_str().ok_or_else(|| {
        format!(
            "{}: the hook socket path is not valid UTF-8",
            hook_socket.display()
        )
    })?;
    write(
        &directory.join(PLUGIN_NAME).join(SOCKET_FILE),
        format!("{socket}\n").as_bytes(),
    )?;
    Ok(())
}

/// Toglie la cartella del marketplace, com'è stata composta ([`compose`]):
/// è la disinstallazione (DA6). Escono i cinque file dell'applicazione e poi,
/// se restano vuote, le cartelle che li contenevano fino alla cartella del
/// marketplace; ciò che Totum non ha composto resta, e con lui la cartella che
/// lo contiene. Una cartella che manca già non è un errore.
pub fn remove(directory: &Path) -> std::io::Result<()> {
    for file in files(directory) {
        match std::fs::remove_file(&file) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    for part in [
        "totum/.claude-plugin",
        "totum/hooks",
        "totum/bin",
        "totum",
        ".claude-plugin",
    ] {
        // Una cartella assente, o che contiene altro, resta com'è.
        let _ = std::fs::remove_dir(directory.join(part));
    }
    let _ = std::fs::remove_dir(directory);
    Ok(())
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    fs::write(path, bytes).map_err(|error| detail(path, "write", &error))
}

fn detail(path: &Path, operation: &str, error: &std::io::Error) -> String {
    format!("{}: could not {operation}: {error}", path.display())
}

/// L'hook copiato si esegue: `0755`, con `fs::copy` che porta con sé il
/// contenuto e gli altri bit.
#[cfg(unix)]
fn make_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    let mut permissions = fs::metadata(path)
        .map_err(|error| detail(path, "read", &error))?
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).map_err(|error| detail(path, "chmod", &error))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::testkit::{file, scratch};
    use super::*;

    /// I file sotto una cartella, senza le cartelle, in ordine.
    fn files_under(directory: &Path) -> Vec<String> {
        fn walk(directory: &Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(directory).expect("cartella letta") {
                let path = entry.expect("voce").path();
                if path.is_dir() {
                    walk(&path, found);
                } else {
                    found.push(path.display().to_string());
                }
            }
        }
        let mut found = Vec::new();
        walk(directory, &mut found);
        found.sort();
        found
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
    }

    #[test]
    fn the_marketplace_holds_the_manifest_the_plugin_the_hook_and_the_socket() {
        let scratch = scratch("marketplace");
        let directory = scratch.join(DIRECTORY);
        // Il sorgente non è eseguibile: lo diventa la copia.
        let source = file(&scratch.join(HOOK_BINARY), false);
        let socket = scratch.join("state").join("claude-hook.sock");

        compose(&directory, &socket, &source).expect("composizione");

        let written = files_under(&directory);
        let [manifest_path, plugin_path, hooks_path, hook, socket_file] = files(&directory);
        assert_eq!(read(&manifest_path), MARKETPLACE_MANIFEST);
        assert!(MARKETPLACE_MANIFEST.contains("\"name\": \"totum-local\""));
        assert!(MARKETPLACE_MANIFEST.contains("\"source\": \"./totum\""));
        assert!(
            MARKETPLACE_MANIFEST.contains("\"owner\""),
            "owner è obbligatorio"
        );
        let manifest: serde_json::Value =
            serde_json::from_str(MARKETPLACE_MANIFEST).expect("manifest valido");
        assert_eq!(manifest["plugins"][0]["name"], PLUGIN_NAME);
        assert_eq!(read(&plugin_path), PLUGIN_MANIFEST);
        let plugin: serde_json::Value =
            serde_json::from_str(PLUGIN_MANIFEST).expect("plugin.json valido");
        assert_eq!(
            plugin["name"], PLUGIN_NAME,
            "il plugin è quello del manifest"
        );
        assert_eq!(read(&hooks_path), HOOKS);
        let hooks: serde_json::Value = serde_json::from_str(HOOKS).expect("hooks.json valido");
        // Ogni hook chiama l'eseguibile accanto alla radice del plugin: è
        // dove compose mette la copia.
        for (event, groups) in hooks["hooks"].as_object().expect("gli hook per evento") {
            for group in groups.as_array().expect("gruppi di hook") {
                for hook in group["hooks"].as_array().expect("hook del gruppo") {
                    assert_eq!(
                        hook["command"],
                        format!("\"${{CLAUDE_PLUGIN_ROOT}}/bin/{HOOK_BINARY}\""),
                        "l'hook di {event}"
                    );
                }
            }
        }

        // L'hook è una copia fedele, eseguibile, dove gli hook lo cercano.
        assert!(
            hook.ends_with("totum/bin/totum-claude-hook"),
            "{}",
            hook.display()
        );
        assert_eq!(
            std::fs::read(&hook).expect("hook copiato"),
            b"#!/bin/sh\nexit 0\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let mode = std::fs::metadata(&hook).expect("hook").permissions().mode();
            assert_ne!(mode & 0o111, 0, "l'hook si esegue: {:o}", mode);
        }

        // Il file del socket porta il percorso, assoluto, chiuso da un a capo.
        assert!(
            socket_file.ends_with("totum/totum-hook.socket"),
            "{}",
            socket_file.display()
        );
        assert_eq!(read(&socket_file), format!("{}\n", socket.display()));

        // Nient'altro nella cartella.
        let mut expected: Vec<String> = [
            &manifest_path,
            &plugin_path,
            &hooks_path,
            &hook,
            &socket_file,
        ]
        .iter()
        .map(|path| path.display().to_string())
        .collect();
        expected.sort();
        assert_eq!(written, expected);

        std::fs::remove_dir_all(&scratch).ok();
    }

    #[test]
    fn composing_again_rewrites_the_socket_file() {
        let scratch = scratch("marketplace-again");
        let directory = scratch.join(DIRECTORY);
        let source = file(&scratch.join(HOOK_BINARY), true);
        compose(&directory, &scratch.join("one.sock"), &source).expect("prima composizione");
        compose(&directory, &scratch.join("two.sock"), &source).expect("seconda composizione");
        assert_eq!(
            read(&files(&directory)[4]),
            format!("{}\n", scratch.join("two.sock").display())
        );
        // L'hook non si accumula: la cartella ha sempre gli stessi cinque file.
        assert_eq!(files_under(&directory).len(), 5);
        std::fs::remove_dir_all(&scratch).ok();
    }

    #[test]
    fn removing_takes_what_compose_wrote_and_leaves_what_it_did_not() {
        let scratch = scratch("marketplace-remove");
        let directory = scratch.join(DIRECTORY);
        // Assente: non è un errore.
        remove(&directory).expect("assente");
        let source = file(&scratch.join(HOOK_BINARY), true);
        compose(&directory, &scratch.join("s.sock"), &source).expect("composizione");
        // Ciò che non è di Totum resta, e con lui la cartella che lo contiene.
        let notes = directory.join(PLUGIN_NAME).join("notes.txt");
        std::fs::write(&notes, b"non di Totum").expect("file estraneo");
        remove(&directory).expect("rimozione");
        assert!(notes.is_file());
        assert!(directory.join(PLUGIN_NAME).is_dir());
        assert_eq!(files_under(&directory), [notes.display().to_string()]);
        // Tolti i cinque file, le cartelle vuote vanno via fino alla radice.
        std::fs::remove_file(&notes).expect("via");
        remove(&directory).expect("seconda rimozione");
        assert!(!directory.exists());
        std::fs::remove_dir_all(&scratch).ok();
    }

    #[test]
    fn a_missing_hook_binary_is_an_error_that_names_it() {
        let scratch = scratch("marketplace-missing");
        let error = compose(
            &scratch.join(DIRECTORY),
            &scratch.join("s.sock"),
            &scratch.join("nowhere").join(HOOK_BINARY),
        )
        .expect_err("l'hook manca");
        assert!(
            error.contains("totum-claude-hook") && error.contains("copy"),
            "{error}"
        );
        // Quel che si è scritto prima resta: il manifest e i file del plugin.
        assert!(files(&scratch.join(DIRECTORY))[0].is_file());
        assert!(!files(&scratch.join(DIRECTORY))[3].exists());
        std::fs::remove_dir_all(&scratch).ok();
    }
}
