//! Le prove della disinstallazione: la sequenza è pura, attorno a passi finti
//! che registrano le chiamate e falliscono dove gli si dice. I file veri sono
//! soltanto quelli di prova, sotto la cartella temporanea: nessuna prova
//! ferma un daemon, tocca una registrazione dell'avvio al login, azzera un'
//! identità o legge la cartella di stato dell'account. Quella vera si tocca
//! in `tests/uninstall_flow.rs`, dentro una `HOME` temporanea.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use super::{
    Actions, Choices, CommandLine, Directories, Environment, Plan, ProgramRemoval, StepProgress,
    StepState, System, UNINSTALL_FLAG, UninstallStep, directories, line, parse, perform,
    program_removal, removal_of, remove_settings, run, without_paths,
};
use crate::agents::CLAUDE_TIMEOUT;
use crate::daemon::{CommandError, DaemonError, ErrorKind, Step};

/// I passi finti: registrano ogni chiamata e falliscono, la prima volta, i
/// passi elencati in `fails` — con `DaemonError::Uninstall`, o con l'errore
/// dato in `refusal` per quel passo.
#[derive(Default)]
struct Fake {
    calls: Vec<UninstallStep>,
    fails: Vec<UninstallStep>,
    phones: u64,
    refusal: Option<(UninstallStep, DaemonError)>,
}

impl Fake {
    fn act(&mut self, step: UninstallStep) -> Result<(), DaemonError> {
        self.calls.push(step);
        if self.fails.contains(&step) {
            self.fails.retain(|failed| *failed != step);
            if let Some((refused, error)) = self.refusal.take()
                && refused == step
            {
                return Err(error);
            }
            return Err(DaemonError::Uninstall("fake failure".to_owned()));
        }
        Ok(())
    }

    fn progress(
        &mut self,
        choices: Choices,
        from: Option<UninstallStep>,
        announces: &mut Vec<String>,
    ) -> super::Progress {
        run(choices, from, self, |entry| {
            announces.push(format!("{:?} {:?}", entry.step, entry.state));
        })
    }
}

impl Actions for Fake {
    fn unpair_phones(&mut self) -> Result<u64, DaemonError> {
        self.act(UninstallStep::Phones).map(|_| self.phones)
    }

    fn stop_daemon(&mut self) -> Result<(), DaemonError> {
        self.act(UninstallStep::Stop)
    }

    fn remove_hooks(&mut self) -> Result<(), DaemonError> {
        self.act(UninstallStep::Hooks)
    }

    fn remove_login_item(&mut self) -> Result<(), DaemonError> {
        self.act(UninstallStep::Login)
    }

    fn delete_identity(&mut self) -> Result<(), DaemonError> {
        self.act(UninstallStep::Identity)
    }

    fn remove_settings(&mut self) -> Result<(), DaemonError> {
        self.act(UninstallStep::Settings)
    }
}

fn states(progress: &super::Progress) -> Vec<(&UninstallStep, StepState)> {
    progress
        .steps
        .iter()
        .map(|entry| (&entry.step, entry.state))
        .collect()
}

#[test]
fn the_steps_follow_the_choices_and_two_of_them_are_always_included() {
    assert_eq!(
        Choices::default().steps(),
        [
            UninstallStep::Phones,
            UninstallStep::Stop,
            UninstallStep::Hooks,
            UninstallStep::Login,
            UninstallStep::Identity,
            UninstallStep::Settings
        ]
    );
    // Fermare il daemon e togliere l'avvio al login non si tolgono.
    for step in UninstallStep::ALL {
        assert_eq!(
            step.always(),
            matches!(step, UninstallStep::Stop | UninstallStep::Login)
        );
    }
    assert_eq!(
        (Choices {
            unpair_phones: false,
            remove_hooks: false,
            delete_identity: false,
            keep_settings: true,
        })
        .steps(),
        [UninstallStep::Stop, UninstallStep::Login]
    );
    assert_eq!(
        (Choices {
            keep_settings: true,
            ..Choices::default()
        })
        .steps(),
        [
            UninstallStep::Phones,
            UninstallStep::Stop,
            UninstallStep::Hooks,
            UninstallStep::Login,
            UninstallStep::Identity
        ]
    );
    // Tenerle è l'unica scelta in più, spenta: tutto il resto è spuntato.
    let choices: Choices = serde_json::from_value(serde_json::json!({
        "unpairPhones": true, "removeHooks": true, "deleteIdentity": true, "keepSettings": false
    }))
    .expect("le scelte del foglio");
    assert_eq!(choices, Choices::default());
    // L'ordine è quello dell'esecuzione, e i passi si chiamano come la webview.
    assert!(
        UninstallStep::Phones < UninstallStep::Stop && UninstallStep::Stop < UninstallStep::Hooks
    );
    for (step, wire) in [
        (UninstallStep::Phones, "phones"),
        (UninstallStep::Stop, "stop"),
        (UninstallStep::Hooks, "hooks"),
        (UninstallStep::Login, "login"),
        (UninstallStep::Identity, "identity"),
        (UninstallStep::Settings, "settings"),
    ] {
        assert_eq!(serde_json::to_value(step).expect("serializzabile"), wire);
        assert_eq!(
            serde_json::from_value::<UninstallStep>(serde_json::json!(wire)).expect("letto"),
            step
        );
    }
}

#[test]
fn every_step_is_announced_as_it_runs_and_the_uninstall_ends_finished() {
    let mut fake = Fake {
        phones: 2,
        ..Fake::default()
    };
    let mut announces = Vec::new();
    let progress = fake.progress(Choices::default(), None, &mut announces);
    assert_eq!(
        fake.calls,
        [
            UninstallStep::Phones,
            UninstallStep::Stop,
            UninstallStep::Hooks,
            UninstallStep::Login,
            UninstallStep::Identity,
            UninstallStep::Settings
        ]
    );
    assert_eq!(
        announces,
        [
            "Phones Running",
            "Phones Done",
            "Stop Running",
            "Stop Done",
            "Hooks Running",
            "Hooks Done",
            "Login Running",
            "Login Done",
            "Identity Running",
            "Identity Done",
            "Settings Running",
            "Settings Done",
        ]
    );
    assert!(progress.finished);
    assert_eq!(progress.failed(), None);
    let phones = &progress.steps[0];
    assert_eq!(
        (phones.state, phones.count, phones.error.is_none()),
        (StepState::Done, Some(2), true)
    );
    assert!(
        progress.steps[1..]
            .iter()
            .all(|entry| entry.count.is_none())
    );
    // Sul filo, in camelCase, senza i campi che non ci sono.
    let json = serde_json::to_value(&progress).expect("serializzabile");
    assert_eq!(json["finished"], true);
    assert_eq!(
        json["steps"][0],
        serde_json::json!({ "step": "phones", "state": "done", "count": 2 })
    );
    assert_eq!(
        json["steps"][1],
        serde_json::json!({ "step": "stop", "state": "done" })
    );
    assert_eq!(json["steps"][5]["step"], "settings");

    // Prima di cominciare tutto è in attesa, e non è concluso.
    let planned = super::Progress::planned(Choices::default());
    assert!(!planned.finished);
    assert_eq!(
        states(&planned),
        [
            (&UninstallStep::Phones, StepState::Pending),
            (&UninstallStep::Stop, StepState::Pending),
            (&UninstallStep::Hooks, StepState::Pending),
            (&UninstallStep::Login, StepState::Pending),
            (&UninstallStep::Identity, StepState::Pending),
            (&UninstallStep::Settings, StepState::Pending),
        ]
    );
}

#[test]
fn a_failing_step_stops_the_uninstall_and_says_which() {
    let mut fake = Fake {
        phones: 1,
        fails: vec![UninstallStep::Hooks],
        ..Fake::default()
    };
    let mut announces = Vec::new();
    let progress = fake.progress(Choices::default(), None, &mut announces);
    // Niente dopo il passo fallito.
    assert_eq!(
        fake.calls,
        [
            UninstallStep::Phones,
            UninstallStep::Stop,
            UninstallStep::Hooks
        ]
    );
    assert_eq!(
        states(&progress),
        [
            (&UninstallStep::Phones, StepState::Done),
            (&UninstallStep::Stop, StepState::Done),
            (&UninstallStep::Hooks, StepState::Failed),
            (&UninstallStep::Login, StepState::Pending),
            (&UninstallStep::Identity, StepState::Pending),
            (&UninstallStep::Settings, StepState::Pending),
        ]
    );
    assert!(!progress.finished);
    let failed = progress.failed().expect("il passo fallito");
    assert_eq!(failed.step, UninstallStep::Hooks);
    assert_eq!(
        failed.error.as_ref().map(|error| error.kind),
        Some(ErrorKind::Uninstall)
    );
    assert_eq!(
        announces.last(),
        Some(&"Hooks Failed".to_owned()),
        "il fallimento è annunciato, e dopo più nulla: {announces:?}"
    );
    let json = serde_json::to_value(&progress).expect("serializzabile");
    assert_eq!(
        json["steps"][2],
        serde_json::json!({
            "step": "hooks",
            "state": "failed",
            "error": { "kind": "uninstall", "message": "fake failure" }
        })
    );
    // Con «ferma il daemon» e «avvio al login» soli, il primo che fallisce è
    // uno dei due: un passo senza scelta non si può nemmeno saltare.
    let mut fake = Fake {
        fails: vec![UninstallStep::Login],
        ..Fake::default()
    };
    let progress = fake.progress(
        Choices {
            unpair_phones: false,
            remove_hooks: false,
            delete_identity: false,
            keep_settings: true,
        },
        None,
        &mut Vec::new(),
    );
    assert_eq!(
        states(&progress),
        [
            (&UninstallStep::Stop, StepState::Done),
            (&UninstallStep::Login, StepState::Failed)
        ]
    );
    assert!(!progress.finished);
}

#[test]
fn try_again_resumes_from_the_failed_step_and_does_not_repeat_what_is_done() {
    let mut fake = Fake {
        phones: 3,
        fails: vec![UninstallStep::Hooks],
        ..Fake::default()
    };
    let failed = fake.progress(Choices::default(), None, &mut Vec::new());
    let step = failed.failed().expect("fallito").step;
    let mut announces = Vec::new();
    let resumed = fake.progress(Choices::default(), Some(step), &mut announces);
    // I telefoni non si revocano due volte e il daemon non si ferma due volte:
    // si rifà soltanto il passo fallito, poi si va avanti.
    assert_eq!(
        fake.calls,
        [
            UninstallStep::Phones,
            UninstallStep::Stop,
            UninstallStep::Hooks,
            UninstallStep::Hooks,
            UninstallStep::Login,
            UninstallStep::Identity,
            UninstallStep::Settings
        ]
    );
    assert!(resumed.finished);
    assert!(
        announces
            .iter()
            .all(|announce| { !announce.starts_with("Phones") && !announce.starts_with("Stop") })
    );
    // I passi già fatti risultano fatti; il conteggio l'aveva dato l'esecuzione
    // precedente, e questa non lo reinventa.
    assert_eq!(
        states(&resumed),
        [
            (&UninstallStep::Phones, StepState::Done),
            (&UninstallStep::Stop, StepState::Done),
            (&UninstallStep::Hooks, StepState::Done),
            (&UninstallStep::Login, StepState::Done),
            (&UninstallStep::Identity, StepState::Done),
            (&UninstallStep::Settings, StepState::Done),
        ]
    );
    assert!(
        resumed
            .steps
            .iter()
            .all(|entry| entry.error.is_none() && entry.count.is_none())
    );
}

#[test]
fn resuming_from_a_step_that_is_not_selected_starts_from_the_next_one() {
    let choices = Choices {
        unpair_phones: false,
        remove_hooks: false,
        delete_identity: false,
        keep_settings: true,
    };
    // L'identità non è selezionata, e dopo di lei non resta nulla: non si fa
    // niente e tutto risulta concluso.
    let mut fake = Fake::default();
    let progress = fake.progress(choices, Some(UninstallStep::Identity), &mut Vec::new());
    assert!(fake.calls.is_empty());
    assert!(progress.finished);

    // Dal daemon: i telefoni, che vengono prima, restano fuori.
    let mut fake = Fake {
        phones: 1,
        ..Fake::default()
    };
    let progress = fake.progress(
        Choices::default(),
        Some(UninstallStep::Stop),
        &mut Vec::new(),
    );
    assert_eq!(
        fake.calls,
        [
            UninstallStep::Stop,
            UninstallStep::Hooks,
            UninstallStep::Login,
            UninstallStep::Identity,
            UninstallStep::Settings
        ]
    );
    assert!(progress.finished);
    assert_eq!(progress.steps[0].state, StepState::Done);
    assert_eq!(
        progress.steps[0].count, None,
        "non è stato rifatto, e non inventa un conteggio"
    );

    // Un passo che viene prima del primo selezionato fa tutto.
    let mut fake = Fake::default();
    fake.progress(choices, Some(UninstallStep::Phones), &mut Vec::new());
    assert_eq!(fake.calls, [UninstallStep::Stop, UninstallStep::Login]);
}

#[test]
fn the_wire_forms_are_camel_case_and_the_states_are_four() {
    assert_eq!(serde_json::to_value(StepState::Pending).unwrap(), "pending");
    assert_eq!(serde_json::to_value(StepState::Running).unwrap(), "running");
    assert_eq!(serde_json::to_value(StepState::Done).unwrap(), "done");
    assert_eq!(serde_json::to_value(StepState::Failed).unwrap(), "failed");
    let error = CommandError::new(ErrorKind::AgentNotFound, "claude".to_owned());
    assert_eq!(
        serde_json::to_value(StepProgress {
            step: UninstallStep::Hooks,
            state: StepState::Failed,
            count: None,
            error: Some(error),
        })
        .unwrap(),
        serde_json::json!({ "step": "hooks", "state": "failed", "error": { "kind": "agentNotFound", "message": "claude" } })
    );
}

#[test]
fn the_plan_says_how_the_program_is_removed_on_this_system() {
    let expected = if cfg!(target_os = "macos") {
        ProgramRemoval::Trash
    } else {
        ProgramRemoval::Uninstaller
    };
    assert_eq!(program_removal(), expected);
    let json = serde_json::to_value(Plan {
        phones: Some(2),
        program_removal: ProgramRemoval::Trash,
    })
    .unwrap();
    assert_eq!(
        json,
        serde_json::json!({ "phones": 2, "programRemoval": "trash" })
    );
    let json = serde_json::to_value(Plan {
        phones: None,
        program_removal: ProgramRemoval::Uninstaller,
    })
    .unwrap();
    assert_eq!(
        json,
        serde_json::json!({ "phones": null, "programRemoval": "uninstaller" })
    );
}

#[test]
fn the_last_step_follows_the_system_the_package_and_the_app_image() {
    // Su macOS e su Windows non dipende da dove sta l'eseguibile.
    assert_eq!(
        removal_of(System::MacOs, false, false),
        ProgramRemoval::Trash
    );
    assert_eq!(removal_of(System::MacOs, true, true), ProgramRemoval::Trash);
    assert_eq!(
        removal_of(System::Windows, false, false),
        ProgramRemoval::Uninstaller
    );
    // Su Linux l'AppImage viene prima: anche installata, non ha disinstallatore.
    assert_eq!(
        removal_of(System::Linux, true, true),
        ProgramRemoval::AppImage
    );
    assert_eq!(
        removal_of(System::Linux, true, false),
        ProgramRemoval::Package
    );
    // Fuori da un pacchetto, come in sviluppo, la frase generica.
    assert_eq!(
        removal_of(System::Linux, false, false),
        ProgramRemoval::Uninstaller
    );
    // I nomi sul filo, che la webview traduce.
    for (removal, wire) in [
        (ProgramRemoval::Trash, "trash"),
        (ProgramRemoval::Uninstaller, "uninstaller"),
        (ProgramRemoval::Package, "package"),
        (ProgramRemoval::AppImage, "appImage"),
    ] {
        assert_eq!(serde_json::to_value(removal).unwrap(), wire);
    }
    // Questo eseguibile non sta in un pacchetto: su macOS il Cestino, altrove
    // la frase generica.
    let expected = if cfg!(target_os = "macos") {
        ProgramRemoval::Trash
    } else {
        ProgramRemoval::Uninstaller
    };
    assert_eq!(program_removal(), expected);
}

#[test]
fn the_command_line_is_read_before_anything_else() {
    // Nessun argomento avvia l'applicazione; `--uninstall` da solo disinstalla.
    assert_eq!(parse(Vec::<String>::new()), CommandLine::Run);
    assert_eq!(parse(["--uninstall"]), CommandLine::Uninstall);
    // Tutto il resto è uso scorretto, e lo dice com'è stato scritto.
    assert_eq!(
        parse(["--uninstall", "--keep-settings"]),
        CommandLine::Usage("--uninstall --keep-settings".to_owned())
    );
    assert_eq!(
        parse(["uninstall"]),
        CommandLine::Usage("uninstall".to_owned())
    );
    assert_eq!(parse(["--help"]), CommandLine::Usage("--help".to_owned()));
    assert_eq!(
        parse(["-uninstall"]),
        CommandLine::Usage("-uninstall".to_owned())
    );
    assert_eq!(parse([""]), CommandLine::Usage(String::new()));
    assert_eq!(
        parse(["a", "b", "c"]),
        CommandLine::Usage("a b c".to_owned())
    );
    assert_eq!(UNINSTALL_FLAG, "--uninstall");
}

/// La forma da riga di comando sui passi finti: le righe e il codice d'uscita.
fn performed(fake: &mut Fake) -> (u8, Vec<String>) {
    let mut lines = Vec::new();
    let code = perform(fake, &[], |line| lines.push(line.to_owned()));
    (code, lines)
}

#[test]
fn the_command_line_form_writes_one_line_per_step_and_exits_with_zero() {
    let mut fake = Fake {
        phones: 2,
        ..Fake::default()
    };
    let (code, lines) = performed(&mut fake);
    assert_eq!(code, 0);
    assert_eq!(
        lines,
        [
            "uninstall: phones: done (2)",
            "uninstall: stop: done",
            "uninstall: hooks: done",
            "uninstall: login: done",
            "uninstall: identity: done",
            "uninstall: settings: done",
        ]
    );
    // I passi sono quelli del foglio con tutto spuntato, nell'ordine: uno
    // per riga, e i passi in corso non scrivono nulla.
    assert_eq!(fake.calls.len(), UninstallStep::ALL.len());
    // Senza telefoni il conteggio non si scrive.
    let (code, lines) = performed(&mut Fake::default());
    assert_eq!(code, 0);
    assert_eq!(lines[0], "uninstall: phones: done");
}

#[test]
fn the_command_line_form_stops_at_the_failed_step_and_exits_with_one() {
    let error = DaemonError::FailedStep {
        step: Step::Plugin,
        refusal: Box::new(DaemonError::AgentNotFound(crate::agents::Agent::ClaudeCode)),
    };
    let mut fake = Fake {
        fails: vec![UninstallStep::Hooks],
        refusal: Some((UninstallStep::Hooks, error)),
        ..Fake::default()
    };
    let (code, lines) = performed(&mut fake);
    assert_eq!(code, 1);
    assert_eq!(
        lines,
        [
            "uninstall: phones: done",
            "uninstall: stop: done",
            "uninstall: hooks: failed: agentNotFound (plugin): claude",
        ],
        "un passo fallito chiude la riga: niente dopo"
    );
    // Un errore senza dettaglio non lascia i due punti.
    let mut fake = Fake {
        fails: vec![UninstallStep::Identity],
        refusal: Some((UninstallStep::Identity, DaemonError::Unsupported)),
        ..Fake::default()
    };
    let (code, lines) = performed(&mut fake);
    assert_eq!(code, 1);
    assert_eq!(
        lines.last(),
        Some(&"uninstall: identity: failed: unsupported".to_owned())
    );
}

#[test]
fn a_claude_that_does_not_answer_fails_the_hooks_after_the_timeout_of_the_sheet() {
    // Il comando di `claude` ha la scadenza di DA6: la forma da riga di
    // comando passa dallo stesso `Removal`, che scollega con
    // `agents::disconnect`.
    assert_eq!(CLAUDE_TIMEOUT, Duration::from_secs(60));
    let known = [("<home>", Path::new("/users/someone"))];
    let error = DaemonError::FailedStep {
        step: Step::Plugin,
        refusal: Box::new(DaemonError::Claude(
            "/users/someone/.local/bin/claude plugin uninstall totum@totum-local --scope user \
             --json: timed out after 60 s"
                .to_owned(),
        )),
    };
    let entry = StepProgress {
        step: UninstallStep::Hooks,
        state: StepState::Failed,
        count: None,
        error: Some(CommandError::from(error)),
    };
    assert_eq!(
        line(&entry, &known),
        "uninstall: hooks: failed: pluginCommand (plugin): … plugin uninstall totum@totum-local \
         --scope user --json: timed out after 60 s"
    );
    let mut fake = Fake {
        fails: vec![UninstallStep::Hooks],
        refusal: Some((UninstallStep::Hooks, DaemonError::Claude("…".to_owned()))),
        ..Fake::default()
    };
    assert_eq!(performed(&mut fake).0, 1);
}

#[test]
fn a_technical_error_names_no_path() {
    let home = Path::new("/users/someone");
    let state = Path::new("/users/someone/Library/Application Support/Totum");
    let known = [
        ("<home>", home),
        ("<state>", state),
        ("<temp>", Path::new("/tmp")),
    ];
    // Un percorso che l'account conosce diventa la sua etichetta; ciò che sta
    // sotto, e ogni altro percorso, si perde in un `…` solo per parola persa.
    assert_eq!(
        without_paths(&format!("{}", state.display()), &known),
        "<state>"
    );
    assert_eq!(
        without_paths(
            "un'altra istanza detiene il lock della radice: /users/someone/Library/Application \
             Support/Totum/state.lock (il daemon è in esecuzione?)",
            &known
        ),
        "un'altra istanza detiene il lock della radice: … (il daemon è in esecuzione?)"
    );
    assert_eq!(
        without_paths(
            "/users/someone/Library/Application Support/com.homun.totum/x",
            &known
        ),
        "…"
    );
    assert_eq!(
        without_paths("exit code 1: /usr/bin/env", &known),
        "exit code 1: …"
    );
    // Una chiave del registro di Windows, e un percorso con le barre rovescie.
    assert_eq!(
        without_paths(
            "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\\app.homun.totum.daemon: estraneo",
            &known
        ),
        "… estraneo"
    );
    assert_eq!(
        without_paths("C:\\Users\\someone\\AppData\\Local\\Totum", &known),
        "…"
    );
    // Una radice corta — `/tmp` su Linux — vale come le altre: quattro
    // caratteri sono il minimo perché conti, e ciò che le sta sotto si perde.
    assert_eq!(without_paths("/tmp/totum-x/state.lock", &known), "…");
    assert_eq!(without_paths("in /tmp ora", &known), "in <temp> ora");
    // Un testo senza percorsi resta com'è, e quello vuoto resta vuoto.
    assert_eq!(without_paths("15 s", &known), "15 s");
    assert_eq!(without_paths("", &known), "");
    assert_eq!(
        without_paths("the folder no longer exists", &[]),
        "the folder no longer exists"
    );
    // Senza radici note ogni percorso si perde.
    assert_eq!(without_paths("/a/b c/d", &[]), "…");
}

#[test]
fn the_app_folders_follow_the_rules_of_tauri_on_every_system() {
    let home = Path::new("/users/someone");
    let macos = directories(
        System::MacOs,
        &Environment {
            home: Some(home),
            ..Environment::default()
        },
    )
    .unwrap();
    assert_eq!(
        macos,
        Directories {
            config: PathBuf::from("/users/someone/Library/Application Support/com.homun.totum"),
            data: PathBuf::from("/users/someone/Library/Application Support/com.homun.totum"),
        }
    );
    // Windows: `%APPDATA%` per entrambe.
    let windows = directories(
        System::Windows,
        &Environment {
            home: Some(home),
            appdata: Some(OsStr::new("C:\\Users\\someone\\AppData\\Roaming")),
            ..Environment::default()
        },
    )
    .unwrap();
    let roaming = PathBuf::from("C:\\Users\\someone\\AppData\\Roaming").join("com.homun.totum");
    assert_eq!(windows.config, roaming);
    assert_eq!(windows.config, windows.data);
    assert!(
        directories(
            System::Windows,
            &Environment {
                home: Some(home),
                ..Environment::default()
            }
        )
        .is_err()
    );
    // Linux: le variabili XDG quando ci sono, non sono vuote e sono assolute.
    let linux = |xdg_config_home: Option<&OsStr>, xdg_data_home: Option<&OsStr>| {
        directories(
            System::Linux,
            &Environment {
                home: Some(home),
                xdg_config_home,
                xdg_data_home,
                ..Environment::default()
            },
        )
        .unwrap()
    };
    let given = linux(Some(OsStr::new("/xdg/cfg")), Some(OsStr::new("/xdg/data")));
    assert_eq!(given.config, PathBuf::from("/xdg/cfg/com.homun.totum"));
    assert_eq!(given.data, PathBuf::from("/xdg/data/com.homun.totum"));
    // Assenti, vuote o relative: sotto la casa, come fa `dirs`.
    for (config, data) in [
        (None, None),
        (Some(OsStr::new("")), Some(OsStr::new(""))),
        (Some(OsStr::new("relative")), Some(OsStr::new("./data"))),
    ] {
        let fallback = linux(config, data);
        assert_eq!(
            fallback.config,
            PathBuf::from("/users/someone/.config/com.homun.totum")
        );
        assert_eq!(
            fallback.data,
            PathBuf::from("/users/someone/.local/share/com.homun.totum")
        );
    }
    // Solo una variabile data è di Tauri: su Linux e Windows non contano le
    // variabili dell'altro sistema.
    let mixed = directories(
        System::Windows,
        &Environment {
            home: Some(home),
            appdata: Some(OsStr::new("C:\\Users\\someone\\AppData\\Roaming")),
            xdg_config_home: Some(OsStr::new("/xdg/cfg")),
            xdg_data_home: Some(OsStr::new("/xdg/data")),
        },
    )
    .unwrap();
    assert_eq!(mixed, windows);
    // Senza la casa dell'account non c'è nulla da comporre.
    assert!(directories(System::MacOs, &Environment::default()).is_err());
    assert!(directories(System::Linux, &Environment::default()).is_err());
}

#[test]
fn the_settings_are_removed_when_not_kept_and_an_absent_file_is_fine() {
    let directory = scratch("settings");
    let settings = directory.join("settings.json");
    // Non c'è: nulla da togliere, e non è un errore.
    remove_settings(&settings).expect("assente");
    std::fs::write(&settings, b"{\"schemaVersion\":1}").expect("documento");
    remove_settings(&settings).expect("rimosso");
    assert!(!settings.exists());
    // Tenerle — `keepSettings` — è non selezionare il passo, e il file resta.
    let kept = Choices {
        keep_settings: true,
        ..Choices::default()
    };
    assert!(!kept.steps().contains(&UninstallStep::Settings));
    std::fs::write(&settings, b"{\"schemaVersion\":1}").expect("documento");
    assert!(settings.exists());
    // Un percorso che non si può togliere è un errore detto, senza il percorso.
    std::fs::remove_file(&settings).ok();
    std::fs::create_dir(&settings).expect("una cartella al posto del file");
    let error = CommandError::from(
        remove_settings(&settings).expect_err("una cartella non si rimuove così"),
    );
    assert_eq!(error.kind, ErrorKind::Uninstall);
    assert!(
        !error.message.contains(&directory.display().to_string()),
        "{}",
        error.message
    );
    std::fs::remove_dir(directory).ok();
}

#[test]
fn the_marketplace_folder_is_removed_down_to_what_totum_composed() {
    let data = scratch("marketplace");
    // Senza area dati, o senza la cartella, non c'è nulla da togliere.
    crate::agents::remove_marketplace(None).expect("senza area dati");
    crate::agents::remove_marketplace(Some(&data)).expect("assente");

    let folder = data.join(crate::agents::MARKETPLACE_DIRECTORY);
    let files = [
        folder.join(".claude-plugin/marketplace.json"),
        folder.join("totum/.claude-plugin/plugin.json"),
        folder.join("totum/hooks/hooks.json"),
        folder.join("totum/bin/totum-claude-hook"),
        folder.join("totum/totum-hook.socket"),
    ];
    for file in &files {
        std::fs::create_dir_all(file.parent().expect("cartella")).expect("cartella di prova");
        std::fs::write(file, b"x").expect("file di prova");
    }
    crate::agents::remove_marketplace(Some(&data)).expect("rimozione");
    assert!(
        !folder.exists(),
        "vuota, va via anche la cartella: {}",
        folder.display()
    );

    // Un file che Totum non ha composto resta, e con lui la cartella che lo
    // contiene: la disinstallazione toglie soltanto ciò che conosce.
    for file in &files {
        std::fs::create_dir_all(file.parent().expect("cartella")).expect("cartella di prova");
        std::fs::write(file, b"x").expect("file di prova");
    }
    let foreign = folder.join("totum/notes.txt");
    std::fs::write(&foreign, b"non di Totum").expect("file estraneo");
    crate::agents::remove_marketplace(Some(&data)).expect("rimozione");
    assert!(files.iter().all(|file| !file.exists()));
    assert!(foreign.is_file());
    assert!(
        folder.join("totum").is_dir(),
        "contiene ancora il file estraneo"
    );
    assert!(!folder.join(".claude-plugin").exists(), "vuota, va via");
    std::fs::remove_dir_all(&data).ok();
}

/// Una cartella di prova univoca, già creata: chi la usa la rimuove.
fn scratch(label: &str) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let directory = std::env::temp_dir().join(format!(
        "totum-desktop-uninstall-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("cartella di prova");
    directory
}

#[cfg(target_os = "macos")]
#[test]
fn on_macos_the_bundle_of_the_executable_is_what_finder_reveals() {
    use super::bundle_of;
    assert_eq!(
        bundle_of(Path::new(
            "/Applications/Totum.app/Contents/MacOS/totum-desktop"
        )),
        Some(PathBuf::from("/Applications/Totum.app"))
    );
    assert_eq!(
        bundle_of(Path::new("/Users/a/target/debug/totum-desktop")),
        None
    );
}
