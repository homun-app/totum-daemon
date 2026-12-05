//! Prove supplementari di M3.2 sulla CLI: gli usi errati di `watch`, `decide`
//! e `reply` escono con 2 prima di toccare lo stato — compresi un identificativo
//! di sessione o di richiesta fuori formato, che non è una richiesta
//! sconosciuta; senza radice o senza endpoint i tre comandi escono con 3 e la
//! diagnosi nomina `local-test` e il comando che lo abilita; una voce
//! `local-test` alterata a mano è segnalata nell'elenco e `enable --confirm` la
//! ripristina.
//!
//! Ogni prova usa una HOME temporanea sotto `/tmp`: nessun comando tocca il
//! profilo reale e nessun daemon viene avviato.

#![cfg(unix)]

use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use totum_daemon::identity;
use totum_daemon::journal::Journal;
use totum_daemon::platform;
use totum_daemon::streaming::{self, Decoded};

const ENABLE: &str = "totum controllers local-test enable --confirm";

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-cli-m32-rules");
        fs::create_dir_all(base).expect("directory base creabile");
        let path = base.join(format!(
            "{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).expect("directory di prova creabile");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
            .expect("permessi della directory di prova");
        Scratch { path }
    }

    fn state(&self) -> PathBuf {
        #[cfg(target_os = "macos")]
        {
            self.path.join("Library/Application Support/Totum")
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.path.join("state/totum")
        }
    }

    /// Radice inizializzata come dopo il primo avvio del daemon.
    fn initialize(&self) -> PathBuf {
        let state = self.state();
        fs::create_dir_all(&state).expect("radice di prova creabile");
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700))
            .expect("permessi della radice di prova");
        let verified = platform::prepare_root(&state).expect("radice verificata");
        let mut locked = platform::lock(verified).expect("lock della radice");
        identity::initialize(&mut locked).expect("identità inizializzata");
        state
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_totum"));
        command.env("HOME", &self.path);
        if cfg!(not(target_os = "macos")) {
            command.env("XDG_STATE_HOME", self.path.join("state"));
            command.env("XDG_CONFIG_HOME", self.path.join("config"));
        }
        command.args(args).output().expect("totum eseguito")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("uscita con codice")
}

fn entries(root: &Path) -> Vec<String> {
    let Ok(read) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut names: Vec<String> = read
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

/// Quanti eventi `controllerChanged` di `local-test` portano il tipo indicato.
fn controller_changes(state: &Path, change: &str) -> usize {
    let verified = platform::prepare_root(state).expect("radice verificata");
    let locked = platform::lock(verified).expect("lock della radice");
    let (journal, _) = Journal::open(locked.share()).expect("journal");
    journal
        .read_after(0, 16)
        .expect("lettura del journal")
        .iter()
        .filter_map(|event| match streaming::decode(&event.payload) {
            Ok(Decoded::Event(event)) => Some(event.payload),
            Ok(Decoded::Foreign) => None,
            Err(error) => panic!("evento del flusso non valido: {error}"),
        })
        .filter(|payload| {
            payload.contains("\"controllerChanged\"")
                && payload.contains("\"local-test\"")
                && payload.contains(&format!("\"{change}\""))
        })
        .count()
}

/// Sostituisce `controllers.json` con i byte indicati, con le protezioni che
/// il daemon esige.
fn write_registry(state: &Path, bytes: &[u8]) {
    let verified = platform::prepare_root(state).expect("radice verificata");
    fs::remove_file(state.join("controllers.json")).expect("registro rimosso");
    let mut file = verified
        .create_file(OsStr::new("controllers.json"))
        .expect("registro di prova");
    file.write_all(bytes).expect("registro scritto");
}

#[test]
fn usage_errors_exit_two_before_touching_the_state() {
    let scratch = Scratch::new("usage");
    assert!(entries(&scratch.path).is_empty());

    for args in [
        vec!["watch", "--bogus"],
        vec!["watch", "extra"],
        vec!["watch", "--json", "--json"],
        vec!["watch", "--once", "--once", "--json"],
        vec!["decide"],
        vec!["decide", "sess.one"],
        vec!["decide", "sess.one", "req.one"],
        vec!["decide", "sess.one", "req.one", "maybe", "--confirm"],
        vec![
            "decide",
            "sess.one",
            "req.one",
            "approve",
            "extra",
            "--confirm",
        ],
        vec![
            "decide",
            "sess.one",
            "req.one",
            "approve",
            "--reason",
            "troppo",
            "--confirm",
        ],
        vec!["decide", "sess.one", "req.one", "approve", "--bogus"],
        vec![
            "decide",
            "sess.one",
            "req.one",
            "approve",
            "--confirm",
            "--confirm",
        ],
        vec!["decide", "sess.one", "req.one", "reject", "--reason"],
        vec![
            "decide", "sess.one", "req.one", "reject", "--reason", "x", "--reason", "y",
        ],
        vec![
            "decide",
            "sess.one",
            "req.one",
            "reject",
            "--reason",
            "",
            "--confirm",
        ],
        vec!["decide", "sess.one", "req.one", "reject", "--reason="],
        vec!["reply"],
        vec!["reply", "sess.one"],
        vec!["reply", "sess.one", "req.one"],
        vec!["reply", "sess.one", "req.one", ""],
        vec!["reply", "sess.one", "req.one", "testo", "ancora"],
        vec!["reply", "sess.one", "req.one", "testo", "--reason", "x"],
        vec![
            "reply",
            "sess.one",
            "req.one",
            "testo",
            "--confirm",
            "--confirm",
        ],
    ] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 2, "{args:?}: {}", stderr(&output));
        assert!(stdout(&output).is_empty(), "{args:?}");
        let stderr = stderr(&output);
        assert!(stderr.contains("Uso: totum"), "{args:?}: {stderr}");
        assert!(
            stderr.contains("totum controllers local-test enable --confirm"),
            "{args:?}: l'uso nomina il comando che abilita il controller: {stderr}"
        );
    }
    assert!(
        entries(&scratch.path).is_empty(),
        "nessun accesso allo stato: {:?}",
        entries(&scratch.path)
    );
}

#[test]
fn a_command_text_outside_the_contract_limits_is_a_usage_error() {
    let scratch = Scratch::new("limits");
    for (args, expected) in [
        (
            vec![
                "reply".to_owned(),
                "sess.one".to_owned(),
                "req.one".to_owned(),
                "x".repeat(4097),
                "--confirm".to_owned(),
            ],
            "command.text",
        ),
        (
            vec![
                "decide".to_owned(),
                "sess.one".to_owned(),
                "req.one".to_owned(),
                "reject".to_owned(),
                "--reason".to_owned(),
                "x".repeat(257),
                "--confirm".to_owned(),
            ],
            "command.reason",
        ),
        (
            vec![
                "reply".to_owned(),
                "sess.one".to_owned(),
                "req.one".to_owned(),
                "riga\u{7}".to_owned(),
                "--confirm".to_owned(),
            ],
            "control character",
        ),
    ] {
        let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = scratch.run(&borrowed);
        assert_eq!(code(&output), 2, "{borrowed:?}: {}", stderr(&output));
        assert!(stdout(&output).is_empty());
        let stderr = stderr(&output);
        assert!(stderr.contains(expected), "{borrowed:?}: {stderr}");
    }
    assert!(
        entries(&scratch.path).is_empty(),
        "nessun accesso allo stato"
    );

    // Entro i limiti il testo è ammesso: lo si verifica con una radice
    // inizializzata ma senza endpoint, dove il comando si ferma prima della
    // rete con l'uscita 3 e non con l'errore d'uso.
    let state = scratch.initialize();
    let before = entries(&state);
    let text = "y".repeat(4096);
    let output = scratch.run(&["reply", "sess.one", "req.one", &text, "--confirm"]);
    assert_eq!(code(&output), 3, "{}", stderr(&output));
    let stderr = stderr(&output);
    assert!(
        stderr.contains("endpoint del controller assente"),
        "{stderr}"
    );
    assert!(!stderr.contains("Uso: totum"), "{stderr}");
    assert_eq!(entries(&state), before, "lo stato non cambia");
}

/// Argomenti di `decide` e di `reply` per la sessione e la richiesta indicate.
fn identifier_commands(session: &str, request: &str) -> [Vec<String>; 2] {
    [
        vec![
            "decide".to_owned(),
            session.to_owned(),
            request.to_owned(),
            "approve".to_owned(),
            "--confirm".to_owned(),
        ],
        vec![
            "reply".to_owned(),
            session.to_owned(),
            request.to_owned(),
            "testo".to_owned(),
            "--confirm".to_owned(),
        ],
    ]
}

#[test]
fn malformed_identifiers_exit_two_before_the_state_and_the_network() {
    // La sessione e la richiesta sono identificatori del contratto: fuori
    // formato è un uso errato, non una richiesta sconosciuta, e lo si decide
    // prima dello stato e della rete.
    let scratch = Scratch::new("malformed");
    let too_long = "s".repeat(129);
    let mut cases: Vec<(String, String, &str)> = [
        ("sess one", "req.one", "SessionId"),
        ("sess.one", "req one", "RequestId"),
        ("", "req.one", "SessionId"),
        ("sess.one", "", "RequestId"),
        ("sess/one", "req.one", "SessionId"),
        ("sess.one", "req@one", "RequestId"),
    ]
    .into_iter()
    .map(|(session, request, field)| (session.to_owned(), request.to_owned(), field))
    .collect();
    cases.push((too_long.clone(), "req.one".to_owned(), "SessionId"));
    cases.push(("sess.one".to_owned(), too_long, "RequestId"));

    // Senza radice l'uso errato viene prima dell'uscita 3 della radice
    // assente, e nulla viene creato.
    for (session, request, field) in &cases {
        for args in identifier_commands(session, request) {
            let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
            let output = scratch.run(&borrowed);
            assert_eq!(code(&output), 2, "{borrowed:?}: {}", stderr(&output));
            assert!(stdout(&output).is_empty(), "{borrowed:?}");
            let stderr = stderr(&output);
            assert!(stderr.contains("Uso: totum"), "{borrowed:?}: {stderr}");
            assert!(stderr.contains(field), "{borrowed:?}: {stderr}");
            assert!(
                !stderr.contains("richiesta sconosciuta")
                    && !stderr.contains("radice di stato assente"),
                "{borrowed:?}: {stderr}"
            );
        }
    }
    assert!(
        entries(&scratch.path).is_empty(),
        "nessun accesso allo stato: {:?}",
        entries(&scratch.path)
    );

    // Con lo stato inizializzato e il daemon fermo vale lo stesso: 2, non il 3
    // dell'endpoint assente, e lo stato non cambia.
    let state = scratch.initialize();
    let before = entries(&state);
    for (session, request, field) in &cases {
        for args in identifier_commands(session, request) {
            let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
            let output = scratch.run(&borrowed);
            assert_eq!(code(&output), 2, "{borrowed:?}: {}", stderr(&output));
            assert!(stdout(&output).is_empty(), "{borrowed:?}");
            let stderr = stderr(&output);
            assert!(stderr.contains(field), "{borrowed:?}: {stderr}");
            assert!(
                !stderr.contains("endpoint del controller assente"),
                "{borrowed:?}: {stderr}"
            );
        }
    }
    assert_eq!(entries(&state), before, "lo stato non cambia");

    // Un identificativo nel formato passa il controllo: il comando arriva
    // alla scoperta dell'endpoint e si ferma lì, con l'uscita 3.
    let output = scratch.run(&["decide", "sess.one", "req.one", "approve", "--confirm"]);
    assert_eq!(code(&output), 3, "{}", stderr(&output));
    assert!(stderr(&output).contains("endpoint del controller assente"));
}

#[test]
fn without_a_state_the_three_commands_exit_three_and_name_local_test() {
    let scratch = Scratch::new("absent");
    for args in [
        vec!["watch", "--once"],
        vec!["watch", "--once", "--json"],
        vec!["decide", "sess.one", "req.one", "approve", "--confirm"],
        vec!["reply", "sess.one", "req.one", "testo", "--confirm"],
    ] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 3, "{args:?}: {}", stderr(&output));
        assert!(
            stdout(&output).is_empty(),
            "{args:?}: nessun esito presunto"
        );
        let stderr = stderr(&output);
        assert!(
            stderr.contains("radice di stato assente"),
            "{args:?}: {stderr}"
        );
        assert!(stderr.contains("local-test"), "{args:?}: {stderr}");
        assert!(stderr.contains(ENABLE), "{args:?}: {stderr}");
    }
    assert!(
        entries(&scratch.path).is_empty(),
        "la scoperta non crea nulla: {:?}",
        entries(&scratch.path)
    );
}

#[test]
fn without_the_endpoint_the_three_commands_exit_three_without_creating_it() {
    // Stato inizializzato ma daemon fermo e `local-test` mai abilitato: per
    // il client l'endpoint è assente, e la scoperta non lo crea.
    let scratch = Scratch::new("no-endpoint");
    let state = scratch.initialize();
    let before = entries(&state);
    assert!(
        !before
            .iter()
            .any(|name| name.starts_with("controller.sock")),
        "{before:?}"
    );
    for args in [
        vec!["watch", "--once"],
        vec!["decide", "sess.one", "req.one", "approve", "--confirm"],
        vec!["reply", "sess.one", "req.one", "testo", "--confirm"],
    ] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 3, "{args:?}: {}", stderr(&output));
        assert!(stdout(&output).is_empty());
        let stderr = stderr(&output);
        assert!(
            stderr.contains("endpoint del controller assente o non in ascolto"),
            "{args:?}: {stderr}"
        );
        assert!(stderr.contains("local-test"), "{args:?}: {stderr}");
        assert!(stderr.contains(ENABLE), "{args:?}: {stderr}");
    }
    assert_eq!(entries(&state), before, "lo stato non cambia");
}

#[test]
fn an_altered_local_test_entry_is_listed_and_repaired_with_confirmation() {
    let scratch = Scratch::new("altered");
    let state = scratch.initialize();
    let output = scratch.run(&["controllers", "local-test", "enable", "--confirm"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let registry = state.join("controllers.json");

    // La voce viene alterata scrivendo il file a mano, come farebbe un utente:
    // l'elenco lo dichiara con il suffisso previsto.
    let before = fs::read_to_string(&registry).expect("registro");
    assert!(before.contains("\"maxClass\":\"high\""), "{before}");
    let altered = before.replace("\"maxClass\":\"high\"", "\"maxClass\":\"low\"");
    assert_ne!(altered, before);
    write_registry(&state, altered.as_bytes());

    let listing = stdout(&scratch.run(&["controllers"]));
    let line = listing
        .lines()
        .find(|line| line.starts_with("local-test "))
        .expect("voce elencata");
    assert!(
        line.ends_with("(grant diversi da quelli fissi: riabilita con --confirm)"),
        "{line}"
    );
    assert!(line.contains("maxClass=low"), "{line}");

    // Senza conferma la riparazione non parte.
    let output = scratch.run(&["controllers", "local-test", "enable"]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("conferma esplicita richiesta"),
        "{}",
        stderr(&output)
    );
    assert_eq!(fs::read_to_string(&registry).expect("registro"), altered);
    assert_eq!(
        controller_changes(&state, "enabled"),
        1,
        "nessun evento senza conferma"
    );

    // Con conferma la voce torna ai valori fissi, con una revisione nuova e un
    // evento `enabled`, e l'elenco non porta più il suffisso.
    let output = scratch.run(&["controllers", "local-test", "enable", "--confirm"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(
        stdout(&output).contains("abilitazione: controller local-test con revisione 2."),
        "{}",
        stdout(&output)
    );
    let listing = stdout(&scratch.run(&["controllers"]));
    assert!(!listing.contains("grant diversi"), "{listing}");
    assert!(
        listing.contains(
            "local-test \"Prova locale\" active rev=2 maxClass=high kinds=approval,input destinations=hub"
        ),
        "{listing}"
    );
    assert_eq!(controller_changes(&state, "enabled"), 2);
}

#[test]
fn an_intact_local_test_entry_is_not_changed_by_enable() {
    let scratch = Scratch::new("intact");
    let state = scratch.initialize();
    let output = scratch.run(&["controllers", "local-test", "enable", "--confirm"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let registry = state.join("controllers.json");
    let before = fs::read(&registry).expect("registro");
    for args in [
        vec!["controllers", "local-test", "enable", "--confirm"],
        vec!["controllers", "local-test", "enable"],
    ] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 0, "{args:?}: {}", stderr(&output));
        assert!(
            stdout(&output).contains("nessuna modifica"),
            "{args:?}: {}",
            stdout(&output)
        );
        assert_eq!(fs::read(&registry).expect("registro"), before, "{args:?}");
    }
    assert_eq!(controller_changes(&state, "enabled"), 1, "un solo evento");
}

#[test]
fn a_revoked_altered_local_test_entry_is_restored_by_enable() {
    // Una voce revocata e alterata è disabilitata: l'elenco non porta il
    // suffisso, perché non c'è un endpoint che la voce dovrebbe abilitare, ma
    // `enable --confirm` la riporta attiva con i valori fissi.
    let scratch = Scratch::new("revoked");
    let state = scratch.initialize();
    scratch.run(&["controllers", "local-test", "enable", "--confirm"]);
    scratch.run(&["controllers", "local-test", "disable"]);
    let revoked = fs::read_to_string(state.join("controllers.json")).expect("registro");
    assert!(revoked.contains("\"Prova locale\""), "{revoked}");
    let altered = revoked.replace("\"Prova locale\"", "\"Drift\"");
    write_registry(&state, altered.as_bytes());

    let listing = stdout(&scratch.run(&["controllers"]));
    assert!(
        listing.contains("local-test \"Drift\" revoked rev=2"),
        "{listing}"
    );
    assert!(!listing.contains("grant diversi"), "{listing}");
    let output = scratch.run(&["controllers", "local-test", "enable", "--confirm"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let listing = stdout(&scratch.run(&["controllers"]));
    assert!(
        listing.contains("local-test \"Prova locale\" active rev=3"),
        "{listing}"
    );
    assert!(!listing.contains("Drift"), "{listing}");
}
