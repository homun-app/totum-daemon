//! Prove d'integrazione del contratto di apertura su Windows.
//!
//! Le prove sono eseguite in CI dal job `windows-non-elevated`, che compila
//! l'albero di prova e le esegue con un account locale effimero e non elevato:
//! `prepare_root` rifiuta correttamente un token elevato. Usano soltanto
//! directory temporanee sotto `target/platform-tests`.

#![cfg(windows)]

use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use totum_daemon::platform::{self, PlatformError};

static NEXT: AtomicU32 = AtomicU32::new(0);

fn scratch(label: &str) -> PathBuf {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("radice del workspace")
        .join("target/platform-tests");
    fs::create_dir_all(&base).expect("directory base creabile");
    let path = base.join(format!(
        "{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir(&path).expect("directory di prova creabile");
    path
}

#[test]
fn absent_file_is_reported_as_absent_not_as_a_changed_path() {
    let base = scratch("win-absent");
    let root = platform::prepare_root(&base.join("Totum")).expect("radice preparabile");
    root.verify_path().expect("radice ancora coerente");

    match root.open_file(OsStr::new("config.json")) {
        Err(PlatformError::FileAbsent { path }) => {
            assert_eq!(path, root.path().join("config.json"))
        }
        other => panic!("esito inatteso: {other:?}"),
    }
}

#[test]
fn present_file_is_reopened_with_its_contents() {
    let base = scratch("win-roundtrip");
    let root = platform::prepare_root(&base.join("Totum")).expect("radice preparabile");

    let mut file = root
        .create_file(OsStr::new("config.json"))
        .expect("file creabile");
    file.write_all(b"{\"schemaVersion\":1,\"revision\":0}")
        .expect("contenuto scritto");
    drop(file);

    let mut reopened = root
        .open_file(OsStr::new("config.json"))
        .expect("file riapribile");
    let mut content = String::new();
    reopened
        .read_to_string(&mut content)
        .expect("contenuto leggibile");
    assert_eq!(content, "{\"schemaVersion\":1,\"revision\":0}");
}

#[test]
fn replacement_preserves_an_open_reader_and_publishes_the_new_generation() {
    let base = scratch("win-open-reader-replace");
    let root = platform::prepare_root(&base.join("Totum")).expect("radice preparabile");
    for (name, bytes) in [
        ("config.json", b"previous".as_slice()),
        ("pending.tmp", b"next".as_slice()),
    ] {
        let mut file = root.create_file(OsStr::new(name)).expect("file creato");
        file.write_all(bytes).expect("contenuto scritto");
        file.sync_all().expect("contenuto sincronizzato");
    }
    // Il vecchio handle resta aperto per l'intera sostituzione: nessuna race
    // o attesa rende intermittente questa regressione di MoveFileExW.
    let mut previous = root
        .open_file(OsStr::new("config.json"))
        .expect("lettore aperto");
    root.replace_file(OsStr::new("pending.tmp"), OsStr::new("config.json"))
        .expect("sostituzione con lettore aperto");
    let mut old_bytes = Vec::new();
    previous
        .read_to_end(&mut old_bytes)
        .expect("vecchio handle leggibile");
    assert_eq!(old_bytes, b"previous");
    assert_eq!(fs::read(root.path().join("config.json")).unwrap(), b"next");
    assert!(!root.path().join("pending.tmp").exists());
}

#[test]
fn renamed_or_replaced_root_is_refused_and_never_reported_absent() {
    let base = scratch("win-moved");
    let nominal = base.join("Totum");
    let root = platform::prepare_root(&nominal).expect("radice preparabile");

    let moved = base.join("moved");
    fs::rename(&nominal, &moved).expect("radice rinominata");
    fs::create_dir(&nominal).expect("radice sostituita");

    assert!(matches!(
        root.verify_path(),
        Err(PlatformError::PathChanged { .. })
    ));
    match root.open_file(OsStr::new("config.json")) {
        Err(PlatformError::PathChanged { .. }) => {}
        other => panic!("esito inatteso: {other:?}"),
    }
}

#[test]
fn removed_root_is_a_changed_path_not_an_absent_file() {
    let base = scratch("win-removed");
    let nominal = base.join("Totum");
    let root = platform::prepare_root(&nominal).expect("radice preparabile");
    fs::remove_dir(&nominal).expect("radice rimossa");

    match root.open_file(OsStr::new("config.json")) {
        Err(PlatformError::PathChanged { .. }) => {}
        other => panic!("esito inatteso: {other:?}"),
    }
}

#[test]
fn directory_in_place_of_a_file_is_refused() {
    let base = scratch("win-directory");
    let root = platform::prepare_root(&base.join("Totum")).expect("radice preparabile");
    fs::create_dir(root.path().join("config.json")).expect("directory creata");

    match root.open_file(OsStr::new("config.json")) {
        Err(error) => assert!(
            !matches!(
                error,
                PlatformError::FileAbsent { .. } | PlatformError::PathChanged { .. }
            ),
            "una directory non può diventare assenza o cambio di percorso: {error:?}"
        ),
        Ok(_) => panic!("una directory non deve essere aperta come file"),
    }
}

/// Nomi delle voci di una directory, in ordine.
fn entries(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(directory)
        .expect("directory leggibile")
        .map(|entry| {
            entry
                .expect("voce leggibile")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn the_readonly_open_creates_nothing_and_refuses_a_root_that_is_not_ours() {
    let base = scratch("win-readonly");
    let nominal = base.join("Totum");

    // Assente: nessuna creazione, come su Unix.
    assert!(
        matches!(platform::open_root_readonly(&nominal), Ok(None)),
        "una radice assente è `None`"
    );
    assert!(!nominal.exists(), "la scoperta non crea la radice");

    // Conforme: si apre, legge e non crea nulla — nemmeno `state.lock`.
    let prepared = platform::prepare_root(&nominal).expect("radice preparata");
    let mut file = prepared
        .create_file(OsStr::new("config.json"))
        .expect("file di stato creato");
    file.write_all(b"{\"schemaVersion\":1,\"revision\":0}")
        .expect("contenuto scritto");
    drop(file);
    drop(prepared);
    let before = entries(&nominal);

    let root = platform::open_root_readonly(&nominal)
        .expect("apertura in sola lettura")
        .expect("la radice conforme si apre");
    assert_eq!(root.path(), nominal.as_path());
    let mut reopened = root
        .open_file(OsStr::new("config.json"))
        .expect("file di stato leggibile dalla radice aperta in sola lettura");
    let mut content = String::new();
    reopened
        .read_to_string(&mut content)
        .expect("contenuto leggibile");
    assert_eq!(content, "{\"schemaVersion\":1,\"revision\":0}");
    assert_eq!(entries(&nominal), before, "l'apertura non crea nulla");

    // Una directory creata a mano, con le protezioni ereditate dal
    // contenitore al posto della DACL protetta: rifiutata, non riparata e non
    // confusa con un'assenza.
    let loose = scratch("win-readonly-loose").join("Totum");
    fs::create_dir(&loose).expect("directory creata a mano");
    match platform::open_root_readonly(&loose) {
        Err(PlatformError::AclViolation { .. }) | Err(PlatformError::WrongOwner { .. }) => {}
        other => panic!("una radice non conforme è un errore, non un'assenza: {other:?}"),
    }
    assert!(loose.is_dir(), "la scoperta non ripara né rimuove nulla");
}

/// La forma del daemon: ogni componente del percorso, separato dal separatore
/// di sistema.
fn daemon_form(path: &Path) -> String {
    use std::path::{Component, Prefix};

    let mut text = String::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                assert!(
                    matches!(prefix.kind(), Prefix::Disk(_)),
                    "soltanto volumi locali: {prefix:?}"
                );
                text.push_str(&prefix.as_os_str().to_string_lossy());
            }
            Component::RootDir => text.push('\\'),
            Component::Normal(name) => {
                if !text.ends_with('\\') {
                    text.push('\\');
                }
                text.push_str(&name.to_string_lossy());
            }
            Component::CurDir | Component::ParentDir => {
                panic!("componente non ammesso: {}", path.display())
            }
        }
    }
    text
}

/// La radice verificata nomina il percorso nominale nella forma del daemon:
/// ricostruito dai suoi componenti, con i separatori di sistema e senza
/// prefisso verbatim. È la forma che il daemon annuncia nella riga di
/// prontezza e che `totum doctor` riporta. Un `PathBuf` costruito con `join`
/// conserva le barre dei percorsi aggiunti: le due forme indicano la stessa
/// radice e come `Path` sono uguali, perché il confronto è per componenti, ma
/// non hanno lo stesso testo.
#[test]
fn the_verified_root_names_the_nominal_path_in_the_daemon_form() {
    let base = scratch("win-form");
    // Un percorso nominale con separatori misti, come quelli che `join`
    // produce.
    let nominal = base.join("localappdata/Totum");
    let mixed = nominal.to_string_lossy().into_owned();
    assert!(
        mixed.contains('/'),
        "il percorso di prova ha separatori misti: {mixed}"
    );

    let root = platform::prepare_root(&nominal).expect("radice preparata");
    let form = root.path().to_string_lossy().into_owned();
    assert_eq!(form, daemon_form(&nominal));
    assert!(
        !form.contains('/'),
        "soltanto separatori di sistema: {form}"
    );
    assert!(
        !form.starts_with("\\\\?\\"),
        "nessun prefisso verbatim: {form}"
    );
    assert!(
        form.ends_with(r"\localappdata\Totum"),
        "le maiuscole sono quelle del percorso nominale: {form}"
    );
    assert_eq!(
        root.path(),
        nominal.as_path(),
        "le due forme indicano la stessa radice"
    );

    // L'apertura in sola lettura nomina la radice allo stesso modo.
    let opened = platform::open_root_readonly(&nominal)
        .expect("apertura in sola lettura")
        .expect("la radice conforme si apre");
    assert_eq!(opened.path().to_string_lossy(), form);
}

/// Come su Unix (`tests/platform.rs`): la radice nominale è assoluta, sta
/// sotto la cartella locale dell'account e ha il nome della piattaforma. Su
/// Windows il nome non è quello del prodotto — `%LOCALAPPDATA%\Totum` è la
/// cartella d'installazione dell'installer NSIS, che lui crea con una DACL che
/// `platform` rifiuta — né la radice sta sotto l'identificatore del pacchetto,
/// le cartelle che il disinstallatore toglie con «Delete app data» (AD-067).
#[test]
fn state_root_is_absolute_and_named() {
    let local =
        PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA nell'ambiente"));
    let root = platform::state_root().expect("radice nominale risolvibile");
    assert!(root.is_absolute());
    assert_eq!(root.parent(), Some(local.as_path()));
    assert_eq!(root.file_name(), Some(OsStr::new("TotumDaemon")));
    assert!(!root.starts_with(local.join("Totum")));
    assert!(!root.starts_with(local.join("com.homun.totum")));
}
