use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::json;

use super::{
    Counts, Invalid, Item, Kind, Release, ReleaseNotes, ReleaseView, Unavailable, WhatsNewView,
    read, view,
};
use crate::agents::Agent;

const ENGLISH: &str = include_str!("../../resources/release-notes/en.json");
const ITALIAN: &str = include_str!("../../resources/release-notes/it.json");
const CONFIG: &str = include_str!("../../tauri.conf.json");

static NEXT: AtomicU32 = AtomicU32::new(0);

/// Una cartella di prova univoca, mai quella delle risorse vere.
fn scratch() -> PathBuf {
    let directory = std::env::temp_dir().join(format!(
        "totum-desktop-release-notes-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("cartella di prova");
    directory
}

fn item(kind: Kind, title: &str) -> Item {
    Item {
        kind,
        title: title.to_owned(),
        text: format!("Testo di {title}"),
        agent: None,
    }
}

fn release(version: &str, items: Vec<Item>) -> Release {
    Release {
        version: version.to_owned(),
        date: "2026-12-19".to_owned(),
        summary: format!("Riassunto di {version}"),
        items,
    }
}

fn notes(releases: Vec<Release>) -> ReleaseNotes {
    ReleaseNotes { releases }
}

fn versions(notes: &ReleaseNotes) -> Vec<String> {
    notes
        .releases
        .iter()
        .map(|release| release.version.clone())
        .collect()
}

fn titles(release: &ReleaseView) -> Vec<&str> {
    release
        .items
        .iter()
        .map(|item| item.title.as_str())
        .collect()
}

#[test]
fn the_shipped_notes_are_valid_in_both_languages_and_describe_the_running_version() {
    let english = ReleaseNotes::parse(ENGLISH.as_bytes()).expect("en.json è valido");
    let italian = ReleaseNotes::parse(ITALIAN.as_bytes()).expect("it.json è valido");
    // Le due lingue hanno lo stesso insieme di versioni, nello stesso ordine,
    // e ciascuna è descritta allo stesso modo: stessa data, stesse voci per
    // genere e agente. Cambiano soltanto i testi.
    assert_eq!(versions(&english), versions(&italian));
    assert!(!english.releases.is_empty());
    for (one, other) in english.releases.iter().zip(&italian.releases) {
        assert_eq!(one.date, other.date, "{}", one.version);
        assert_eq!(one.items.len(), other.items.len(), "{}", one.version);
        for (item, translation) in one.items.iter().zip(&other.items) {
            assert_eq!(
                item.kind, translation.kind,
                "{} · {}",
                one.version, item.title
            );
            assert_eq!(
                item.agent, translation.agent,
                "{} · {}",
                one.version, item.title
            );
        }
    }
    // La prima voce è quella della versione con cui l'applicazione esce: la PR
    // che cambia la versione scrive anche le sue note.
    let first = &english.releases[0];
    assert_eq!(first.version, crate::VERSION);
    assert!(!first.items.is_empty());
    assert!(english.has_notes(crate::VERSION));
    assert!(italian.has_notes(crate::VERSION));
    // Ogni integrazione nomina il suo agente, e la tabella è quella chiusa.
    for release in &english.releases {
        for item in &release.items {
            match item.kind {
                Kind::Integration => assert!(item.agent.is_some(), "{}", item.title),
                Kind::Feature | Kind::Fix => assert!(item.agent.is_none(), "{}", item.title),
            }
        }
    }
    let agents: Vec<Agent> = english.releases[0]
        .items
        .iter()
        .filter_map(|item| item.agent)
        .collect();
    assert!(agents.contains(&Agent::ClaudeCode) && agents.contains(&Agent::ZCode));
    // I file sono risorse del pacchetto, nella cartella da cui `read` li
    // prende: la configurazione li dichiara nella forma a mappa.
    let config: serde_json::Value = serde_json::from_str(CONFIG).expect("tauri.conf.json");
    assert_eq!(
        config["bundle"]["resources"],
        json!({ "resources/release-notes": "release-notes" })
    );
}

#[test]
fn a_valid_document_reads_back_with_its_wire_names() {
    let document = json!({
        "schemaVersion": 1,
        "releases": [
            {
                "version": "1.1.0",
                "date": "2026-12-01",
                "summary": "Due novità.",
                "items": [
                    {
                        "kind": "integration",
                        "title": "ZCode",
                        "text": "L'adapter di ZCode.",
                        "agent": "zcode"
                    },
                    { "kind": "feature", "title": "Notifiche", "text": "Le notifiche." },
                    { "kind": "fix", "title": "Porta occupata", "text": "Un messaggio chiaro." }
                ]
            },
            { "version": "1.0.0", "date": "2026-11-01", "summary": "La prima.", "items": [] }
        ]
    });
    let notes = ReleaseNotes::parse(document.to_string().as_bytes()).expect("documento valido");
    assert_eq!(versions(&notes), ["1.1.0", "1.0.0"]);
    let first = &notes.releases[0];
    assert_eq!(first.date, "2026-12-01");
    assert_eq!(first.items[0].agent, Some(Agent::ZCode));
    assert_eq!(first.items[1].agent, None);
    // Una versione senza voci è lecita, ma non ha note.
    assert!(!notes.has_notes("1.0.0"));
    assert!(notes.has_notes("1.1.0"));
    assert!(!notes.has_notes("1.2.0"));
    // I metadati di build non contano nel riconoscere la versione.
    assert!(notes.has_notes("1.1.0+build.3"));

    // Verso la webview, in camelCase e con i nomi del file.
    let wire = serde_json::to_value(&first.items[0]).expect("serializzabile");
    assert_eq!(
        wire,
        json!({ "kind": "integration", "title": "ZCode", "text": "L'adapter di ZCode.", "agent": "zcode" })
    );
    let bare = serde_json::to_value(&first.items[1]).expect("serializzabile");
    assert_eq!(bare["agent"], serde_json::Value::Null);
    assert_eq!(
        serde_json::to_value(Kind::Fix).expect("serializzabile"),
        "fix"
    );
}

#[test]
fn a_future_schema_is_not_interpreted() {
    let future = json!({ "schemaVersion": 2, "releases": [] });
    assert_eq!(
        ReleaseNotes::parse(future.to_string().as_bytes()),
        Err(Invalid::Schema(2))
    );
    let past = json!({ "schemaVersion": 0, "releases": [] });
    assert_eq!(
        ReleaseNotes::parse(past.to_string().as_bytes()),
        Err(Invalid::Schema(0))
    );
    // Senza lo schema non è il documento: i campi potrebbero significare altro.
    for document in [
        json!({ "releases": [] }),
        json!({ "schemaVersion": "1", "releases": [] }),
        json!({ "schemaVersion": 1.5, "releases": [] }),
        json!([]),
        json!("note"),
        json!(null),
    ] {
        assert!(
            matches!(
                ReleaseNotes::parse(document.to_string().as_bytes()),
                Err(Invalid::Shape(_))
            ),
            "{document}"
        );
    }
    assert!(matches!(ReleaseNotes::parse(b"{"), Err(Invalid::Shape(_))));
}

#[test]
fn a_document_that_is_not_the_expected_one_says_what_is_wrong() {
    let with_items = |items: serde_json::Value| {
        json!({
            "schemaVersion": 1,
            "releases": [{ "version": "1.0.0", "date": "2026-12-19", "summary": "s", "items": items }]
        })
        .to_string()
    };
    // Un agente fuori dalla tabella chiusa.
    let unknown = with_items(json!([
        { "kind": "integration", "title": "Codex", "text": "t", "agent": "codex" }
    ]));
    let error = ReleaseNotes::parse(unknown.as_bytes()).expect_err("agente sconosciuto");
    assert!(
        matches!(&error, Invalid::Shape(detail) if detail.contains("codex")),
        "{error:?}"
    );

    // Un genere che non c'è, un campo che manca, uno sconosciuto, una lista
    // che non lo è.
    for document in [
        with_items(json!([{ "kind": "change", "title": "t", "text": "t" }])),
        with_items(json!([{ "kind": "fix", "title": "t" }])),
        with_items(json!([{ "kind": "fix", "title": "t", "text": "t", "note": "x" }])),
        with_items(json!("nessuna")),
        with_items(json!([{ "kind": "fix", "title": "t", "text": 7 }])),
    ] {
        assert!(
            matches!(
                ReleaseNotes::parse(document.as_bytes()),
                Err(Invalid::Shape(_))
            ),
            "{document}"
        );
    }
    let missing_date = json!({
        "schemaVersion": 1,
        "releases": [{ "version": "1.0.0", "summary": "s", "items": [] }]
    });
    // Il rifiuto nomina il campo che manca.
    match ReleaseNotes::parse(missing_date.to_string().as_bytes()) {
        Err(Invalid::Shape(detail)) => assert!(detail.contains("date"), "{detail}"),
        other => panic!("atteso un documento senza la forma: {other:?}"),
    }
    let foreign = json!({ "schemaVersion": 1, "releases": [], "notes": "x" });
    assert!(matches!(
        ReleaseNotes::parse(foreign.to_string().as_bytes()),
        Err(Invalid::Shape(_))
    ));
    assert!(matches!(
        ReleaseNotes::parse(br#"{"schemaVersion":1,"releases":{}}"#),
        Err(Invalid::Shape(_))
    ));
}

#[test]
fn the_rules_beyond_the_shape_are_enforced() {
    let with = |releases: serde_json::Value| {
        json!({ "schemaVersion": 1, "releases": releases }).to_string()
    };
    let one = |version: &str| {
        json!({ "version": version, "date": "2026-12-19", "summary": "s", "items": [
            { "kind": "fix", "title": "t", "text": "x" }
        ] })
    };
    let rule = |document: String| {
        ReleaseNotes::parse(document.as_bytes()).expect_err("una regola è rotta")
    };

    // Dal più recente al più antico: l'ordine inverso e le ripetizioni no.
    let inverted = with(json!([one("1.0.0"), one("1.1.0")]));
    assert_eq!(
        rule(inverted),
        Invalid::Rule("release 1.1.0 does not come after 1.0.0".to_owned())
    );
    let twice = with(json!([one("1.0.0"), one("1.0.0+build")]));
    assert!(matches!(rule(twice), Invalid::Rule(detail) if detail.contains("1.0.0+build")));
    // Il pre-rilascio viene prima della versione.
    let pre = with(json!([
        one("1.0.0-beta.2"),
        one("1.0.0-beta.1"),
        one("1.0.0-alpha")
    ]));
    assert!(ReleaseNotes::parse(pre.as_bytes()).is_ok());
    let wrong_pre = with(json!([one("1.0.0-alpha"), one("1.0.0-beta.1")]));
    assert!(matches!(rule(wrong_pre), Invalid::Rule(_)));

    // Una versione che non è semantica.
    for version in ["1.0", "v1.0.0", "1.0.0-", "01.0.0", ""] {
        let document = with(json!([one(version)]));
        assert!(
            matches!(&rule(document), Invalid::Rule(detail) if detail.contains("semantic version") && detail.contains(version)),
            "{version}"
        );
    }

    // Le date di calendario, con gli anni bisestili.
    for date in [
        "2026-13-01",
        "2026-00-10",
        "2026-02-30",
        "2023-02-29",
        "2026-12-00",
        "19-12-2026",
        "2026-1-5",
        "2026/12/19",
        "2026-12-19 ",
        "domenica",
    ] {
        let mut value = one("1.0.0");
        value["date"] = json!(date);
        let error = rule(with(json!([value])));
        assert!(
            matches!(&error, Invalid::Rule(detail) if detail.contains("calendar date")),
            "{date}: {error:?}"
        );
    }
    for date in ["2024-02-29", "2000-02-29", "2026-12-31", "2026-04-30"] {
        let mut value = one("1.0.0");
        value["date"] = json!(date);
        assert!(
            ReleaseNotes::parse(with(json!([value])).as_bytes()).is_ok(),
            "{date}"
        );
    }

    // I testi vuoti: il riassunto, il titolo, il testo di una voce.
    for (field, needle) in [("summary", "summary"), ("items", "title or text")] {
        let mut value = one("1.0.0");
        if field == "summary" {
            value["summary"] = json!("  ");
        } else {
            value["items"] = json!([{ "kind": "fix", "title": "t", "text": " " }]);
        }
        let error = rule(with(json!([value])));
        assert!(
            matches!(&error, Invalid::Rule(detail) if detail.contains(needle)),
            "{error:?}"
        );
    }

    // L'agente soltanto su un'integrazione.
    let agent = json!({ "version": "1.0.0", "date": "2026-12-19", "summary": "s", "items": [
        { "kind": "feature", "title": "t", "text": "x", "agent": "zcode" }
    ] });
    assert_eq!(
        rule(with(json!([agent]))),
        Invalid::Rule("release 1.0.0: only an integration can have an agent (\"t\")".to_owned())
    );
    // Un'integrazione senza agente è lecita: una scheda senza stato.
    let bare = json!({ "version": "1.0.0", "date": "2026-12-19", "summary": "s", "items": [
        { "kind": "integration", "title": "t", "text": "x" }
    ] });
    assert!(ReleaseNotes::parse(with(json!([bare])).as_bytes()).is_ok());
}

/// Tre versioni, dalla più recente: `0.3.0` ha un'integrazione, una funzione
/// e una correzione; `0.2.0` due funzioni; `0.1.0` una correzione.
fn three() -> ReleaseNotes {
    let mut integration = item(Kind::Integration, "ZCode");
    integration.agent = Some(Agent::ZCode);
    notes(vec![
        release(
            "0.3.0",
            vec![
                integration,
                item(Kind::Feature, "Notifiche"),
                item(Kind::Fix, "Porta"),
            ],
        ),
        release(
            "0.2.0",
            vec![item(Kind::Feature, "A"), item(Kind::Feature, "B")],
        ),
        release("0.1.0", vec![item(Kind::Fix, "Avvio")]),
    ])
}

#[test]
fn without_a_previous_version_the_page_shows_the_installed_one() {
    let shown = view(Some(&three()), "0.3.0", None, Some(1_766_090_000_000));
    assert_eq!(shown.app_version, "0.3.0");
    assert_eq!(shown.installed_at_ms, Some(1_766_090_000_000));
    // Nessuna versione precedente: il riassunto della versione installata.
    assert_eq!(shown.previous_version, None);
    assert_eq!(shown.summary.as_deref(), Some("Riassunto di 0.3.0"));
    assert_eq!(
        shown.counts,
        Counts {
            integrations: 1,
            features: 1,
            fixes: 1
        }
    );
    // Le schede sono le integrazioni e le funzioni, non le correzioni.
    let cards: Vec<&str> = shown.cards.iter().map(|card| card.title.as_str()).collect();
    assert_eq!(cards, ["ZCode", "Notifiche"]);
    assert_eq!(shown.cards[0].agent, Some(Agent::ZCode));
    let installed = shown.installed.as_ref().expect("la versione installata");
    assert_eq!(installed.version, "0.3.0");
    assert_eq!(installed.date, "2026-12-19");
    assert_eq!(titles(installed), ["ZCode", "Notifiche", "Porta"]);
    // Le versioni precedenti con le note, dalla più recente.
    let earlier: Vec<&str> = shown.earlier.iter().map(|r| r.version.as_str()).collect();
    assert_eq!(earlier, ["0.2.0", "0.1.0"]);
    assert_eq!(titles(&shown.earlier[0]), ["A", "B"]);

    // Sul filo, in camelCase.
    let wire = serde_json::to_value(&shown).expect("serializzabile");
    assert_eq!(wire["appVersion"], "0.3.0");
    assert_eq!(wire["installedAtMs"], 1_766_090_000_000_u64);
    assert_eq!(wire["previousVersion"], serde_json::Value::Null);
    assert_eq!(
        wire["counts"],
        json!({ "integrations": 1, "features": 1, "fixes": 1 })
    );
    assert_eq!(wire["cards"][0]["agent"], "zcode");
    assert_eq!(wire["installed"]["items"][2]["kind"], "fix");
    assert_eq!(wire["earlier"][0]["version"], "0.2.0");
}

#[test]
fn the_news_are_counted_from_the_version_seen_before() {
    let notes = three();
    // Da 0.1.0 a 0.3.0: le versioni in mezzo, dalla più recente.
    let shown = view(Some(&notes), "0.3.0", Some("0.1.0"), None);
    assert_eq!(shown.previous_version.as_deref(), Some("0.1.0"));
    assert_eq!(shown.summary, None, "si conta, non si riassume");
    assert_eq!(
        shown.counts,
        Counts {
            integrations: 1,
            features: 3,
            fixes: 1
        }
    );
    let cards: Vec<&str> = shown.cards.iter().map(|card| card.title.as_str()).collect();
    assert_eq!(cards, ["ZCode", "Notifiche", "A", "B"]);
    assert_eq!(shown.installed_at_ms, None);
    // La versione installata resta la sua scheda, le precedenti le loro.
    assert_eq!(
        titles(shown.installed.as_ref().expect("installata")),
        ["ZCode", "Notifiche", "Porta"]
    );
    assert_eq!(shown.earlier.len(), 2);

    // La versione vista la volta prima è quella subito prima: si conta il
    // soltanto quello che è arrivato dopo.
    let shown = view(Some(&notes), "0.3.0", Some("0.2.0"), None);
    assert_eq!(shown.previous_version.as_deref(), Some("0.2.0"));
    assert_eq!(
        shown.counts,
        Counts {
            integrations: 1,
            features: 1,
            fixes: 1
        }
    );
    assert_eq!(shown.cards.len(), 2);

    // Una versione vista che non è nel file vale come qualsiasi altra: si
    // contano le versioni comprese fra quella e quella in esecuzione.
    let shown = view(Some(&notes), "0.3.0", Some("0.2.5"), None);
    assert_eq!(shown.counts.features, 1);
}

#[test]
fn with_nothing_after_the_version_seen_the_page_shows_the_installed_one() {
    let notes = three();
    // La pagina è già stata vista per questa versione.
    let seen = view(Some(&notes), "0.3.0", Some("0.3.0"), Some(7));
    assert_eq!(seen.previous_version, None);
    assert_eq!(seen.summary.as_deref(), Some("Riassunto di 0.3.0"));
    assert_eq!(seen.installed_at_ms, Some(7));
    assert_eq!(seen.cards.len(), 2);
    // Riportata indietro: la versione vista è più recente di quella in
    // esecuzione, e non c'è nulla da contare.
    let back = view(Some(&notes), "0.2.0", Some("0.3.0"), None);
    assert_eq!(back.previous_version, None);
    assert_eq!(back.summary.as_deref(), Some("Riassunto di 0.2.0"));
    assert_eq!(
        titles(back.installed.as_ref().expect("installata")),
        ["A", "B"]
    );
    assert_eq!(titles(&back.earlier[0]), ["Avvio"]);
    // Una versione vista che non si comprende non conta.
    for previous in ["", "uno.due.tre", "1.0"] {
        let shown = view(Some(&notes), "0.3.0", Some(previous), None);
        assert_eq!(shown.previous_version, None, "{previous:?}");
        assert_eq!(
            shown.summary.as_deref(),
            Some("Riassunto di 0.3.0"),
            "{previous:?}"
        );
    }
    // I metadati di build non distinguono le versioni.
    let same = view(Some(&notes), "0.3.0+build.9", Some("0.3.0"), None);
    assert_eq!(same.previous_version, None);
    assert_eq!(same.summary.as_deref(), Some("Riassunto di 0.3.0"));
}

#[test]
fn a_pre_release_counts_up_to_the_release() {
    let notes = notes(vec![
        release("1.0.0", vec![item(Kind::Feature, "Stabile")]),
        release("1.0.0-rc.1", vec![item(Kind::Fix, "Candidato")]),
        release("1.0.0-beta.2", vec![item(Kind::Feature, "Beta due")]),
        release("1.0.0-beta.1", vec![item(Kind::Feature, "Beta uno")]),
    ]);
    let shown = view(Some(&notes), "1.0.0", Some("1.0.0-beta.2"), None);
    assert_eq!(shown.previous_version.as_deref(), Some("1.0.0-beta.2"));
    assert_eq!(
        shown.counts,
        Counts {
            integrations: 0,
            features: 1,
            fixes: 1
        }
    );
    // `1.0.0-beta.10` viene dopo `1.0.0-beta.2`, non fra `beta.1` e `beta.2`.
    let shown = view(Some(&notes), "1.0.0-beta.10", Some("1.0.0-beta.2"), None);
    assert_eq!(shown.previous_version, None, "nulla fra le due nel file");
    assert_eq!(shown.installed, None);
}

#[test]
fn without_notes_the_page_says_so() {
    // Il pacchetto non ha le note, o non si leggono.
    let shown = view(None, "0.3.0", Some("0.1.0"), Some(3));
    assert_eq!(
        shown,
        WhatsNewView {
            app_version: "0.3.0".to_owned(),
            installed_at_ms: Some(3),
            previous_version: None,
            counts: Counts::default(),
            summary: None,
            cards: Vec::new(),
            installed: None,
            earlier: Vec::new(),
        }
    );
    // La versione in esecuzione non ha una voce: restano le precedenti.
    let shown = view(Some(&three()), "0.4.0", Some("0.3.0"), None);
    assert_eq!(shown.installed, None);
    assert_eq!(shown.summary, None);
    assert!(shown.cards.is_empty());
    let earlier: Vec<&str> = shown.earlier.iter().map(|r| r.version.as_str()).collect();
    assert_eq!(earlier, ["0.3.0", "0.2.0", "0.1.0"]);
    // La versione in esecuzione ha una voce senza note: lo stesso.
    let empty = notes(vec![
        release("0.4.0", Vec::new()),
        release("0.3.0", vec![item(Kind::Fix, "Porta")]),
    ]);
    assert!(!empty.has_notes("0.4.0"));
    let shown = view(Some(&empty), "0.4.0", Some("0.3.0"), None);
    assert_eq!(shown.installed, None);
    assert_eq!(shown.summary, None);
    assert!(shown.cards.is_empty());
    assert_eq!(shown.earlier.len(), 1);
}

#[test]
fn a_missing_file_is_missing_and_an_unreadable_one_says_why() {
    let directory = scratch();
    let absent = directory.join("release-notes").join("en.json");
    assert_eq!(ReleaseNotes::load(&absent), Err(Unavailable::Missing));
    // Al posto del file una cartella: c'è, ma non si legge.
    std::fs::create_dir_all(&absent).expect("cartella al posto del file");
    assert!(matches!(
        ReleaseNotes::load(&absent),
        Err(Unavailable::Unreadable(_))
    ));
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn the_notes_of_a_language_fall_back_to_english() {
    let directory = scratch();
    let folder = directory.join("release-notes");
    std::fs::create_dir_all(&folder).expect("cartella delle note");
    let english = folder.join("en.json");
    let italian = folder.join("it.json");

    // Niente: mancano in entrambe le lingue.
    assert_eq!(read(&directory, "it"), Err(Unavailable::Missing));
    assert_eq!(read(&directory, "en"), Err(Unavailable::Missing));

    // Il solo inglese: l'italiano non c'è, e vale l'inglese.
    std::fs::write(&english, ENGLISH).expect("en.json");
    let notes = read(&directory, "it").expect("ripiego sull'inglese");
    assert_eq!(
        notes.releases[0].summary,
        ReleaseNotes::parse(ENGLISH.as_bytes())
            .expect("en")
            .releases[0]
            .summary
    );
    assert_eq!(read(&directory, "en").expect("inglese").releases.len(), 1);

    // Un italiano che non vale vale come assente.
    std::fs::write(&italian, b"{").expect("it.json rotto");
    assert!(read(&directory, "it").is_ok());
    std::fs::write(&italian, br#"{"schemaVersion":9,"releases":[]}"#).expect("futuro");
    let notes = read(&directory, "it").expect("ripiego");
    assert!(
        notes.releases[0]
            .summary
            .starts_with("Totum on the desktop")
    );

    // L'italiano al suo posto è quello che si legge.
    std::fs::write(&italian, ITALIAN).expect("it.json");
    let notes = read(&directory, "it").expect("italiano");
    assert!(notes.releases[0].summary.starts_with("Totum sul desktop"));

    // Un inglese che non vale non ha ripiego.
    // Di un altro schema: non si interpreta, e lo dice.
    std::fs::write(&english, br#"{"schemaVersion":2,"releases":[]}"#).expect("en.json futuro");
    assert_eq!(
        read(&directory, "fr"),
        Err(Unavailable::Invalid(Invalid::Schema(2)))
    );
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn what_went_wrong_is_described() {
    assert_eq!(Unavailable::Missing.to_string(), "the file is not there");
    assert_eq!(
        Unavailable::Unreadable("permission denied".to_owned()).to_string(),
        "the file cannot be read: permission denied"
    );
    assert_eq!(
        Unavailable::Invalid(Invalid::Shape("x".to_owned())).to_string(),
        "not the expected document: x"
    );
    assert_eq!(
        Unavailable::Invalid(Invalid::Schema(7)).to_string(),
        "schema 7 is not understood"
    );
    assert_eq!(
        Unavailable::Invalid(Invalid::Rule("y".to_owned())).to_string(),
        "a rule is broken: y"
    );
}
