//! Le prove della disinstallazione: la sequenza è pura, attorno a passi finti
//! che registrano le chiamate e falliscono dove gli si dice. I file veri sono
//! soltanto quelli di prova, sotto la cartella temporanea: nessuna prova
//! ferma un daemon, tocca una registrazione dell'avvio al login, azzera un'
//! identità o legge la cartella di stato dell'account. Quella vera si tocca
//! in `tests/uninstall_flow.rs`, dentro una `HOME` temporanea.

#[cfg(target_os = "macos")]
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use super::{
    Actions, Choices, Plan, ProgramRemoval, StepProgress, StepState, UninstallStep,
    program_removal, remove_settings, run,
};
use crate::daemon::{CommandError, DaemonError, ErrorKind};

/// I passi finti: registrano ogni chiamata e falliscono, la prima volta, i
/// passi elencati in `fails`.
#[derive(Default)]
struct Fake {
    calls: Vec<UninstallStep>,
    fails: Vec<UninstallStep>,
    phones: u64,
}

impl Fake {
    fn act(&mut self, step: UninstallStep) -> Result<(), DaemonError> {
        self.calls.push(step);
        if self.fails.contains(&step) {
            self.fails.retain(|failed| *failed != step);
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
