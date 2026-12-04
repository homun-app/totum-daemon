//! Prove D9 dei flussi dei controller: snapshot, cursore opaco, ripresa,
//! heartbeat e cambi dei grant, con il journal reale e un controller simulato.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

use totum_contract::ids::{ProjectId, SessionId};
use totum_daemon::journal::Journal;
use totum_daemon::journal::{RetentionLimits, RetentionOutcome};
use totum_daemon::platform;
use totum_daemon::streaming::{
    self, CloseReason, Cursor, Destination, Grants, HubStream, Projection, Resume, ResyncReason,
    StreamError, StreamEvent, StreamEventId,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/d9-stream-tests");
        std::fs::create_dir_all(&base).expect("directory di prova");
        let path = base.join(format!(
            "{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("radice di prova");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open_journal(root: &Path) -> Journal {
    let verified = platform::prepare_root(root).expect("radice verificata");
    let locked = platform::lock(verified).expect("lock della radice");
    Journal::open(locked.share())
        .expect("apertura del journal")
        .0
}

fn project(value: &str) -> Destination {
    Destination::project(value.parse::<ProjectId>().expect("progetto"))
}

fn session(value: &str) -> Destination {
    Destination::session(value.parse::<SessionId>().expect("sessione"))
}

fn event(id: &str, destination: Destination) -> StreamEvent {
    StreamEvent {
        event_id: StreamEventId::new(id).expect("identificativo"),
        destination,
        project: None,
        payload: format!("payload of {id}"),
    }
}

fn publish(journal: &mut Journal, event: &StreamEvent) -> u64 {
    streaming::publish(journal, event).expect("pubblicazione")
}

fn grants(destinations: impl IntoIterator<Item = Destination>) -> Grants {
    Grants::new(destinations)
}

fn set_of(destinations: impl IntoIterator<Item = Destination>) -> BTreeSet<Destination> {
    destinations.into_iter().collect()
}

fn resumed(
    resume: Resume,
) -> (
    totum_daemon::streaming::StreamId,
    Cursor,
    Vec<streaming::Delivery>,
) {
    match resume {
        Resume::Resumed {
            stream,
            cursor,
            deliveries,
            ..
        } => (stream, cursor, deliveries),
        other => panic!("attesa una ripresa, trovata {other:?}"),
    }
}

fn ids(deliveries: &[streaming::Delivery]) -> Vec<String> {
    deliveries
        .iter()
        .map(|delivery| delivery.event.event_id.as_str().to_owned())
        .collect()
}

#[test]
fn d9_contract_2_a_repeated_delivery_is_projected_once() {
    let scratch = Scratch::new();
    let mut journal = open_journal(&scratch.0.join("state"));
    let mut hub = HubStream::new();
    hub.register("controller-1", grants([Destination::hub()]))
        .expect("registrazione");

    let snapshot = hub.snapshot(&journal, "controller-1").expect("snapshot");

    let repeated = event("evt.one", Destination::hub());
    publish(&mut journal, &repeated);
    publish(&mut journal, &repeated);

    let mut projection = Projection::default();
    let poll = hub.poll(&journal, snapshot.stream, 10).expect("consegna");
    assert_eq!(ids(&poll.deliveries), vec!["evt.one", "evt.one"]);
    assert_eq!(poll.deliveries[0].stream_seq, 1);
    assert_eq!(poll.deliveries[1].stream_seq, 2);
    assert!(projection.apply(&poll.deliveries[0]));
    assert!(!projection.apply(&poll.deliveries[1]));
    assert_eq!(projection.len(), 1);

    // La stessa consegna ripetuta dopo una riconnessione non duplica lo stato.
    hub.disconnect(snapshot.stream).expect("disconnessione");
    let (_, _, repeated_deliveries) = resumed(
        hub.resume(&journal, "controller-1", &snapshot.cursor)
            .expect("ripresa"),
    );
    assert_eq!(ids(&repeated_deliveries), vec!["evt.one", "evt.one"]);
    for delivery in &repeated_deliveries {
        projection.apply(delivery);
    }
    assert_eq!(projection.len(), 1);
}

#[test]
fn d9_contract_7_two_hubs_keep_cursors_and_events_apart() {
    let first = Scratch::new();
    let second = Scratch::new();
    let mut first_journal = open_journal(&first.0.join("state"));
    let mut second_journal = open_journal(&second.0.join("state"));

    let mut first_hub = HubStream::new();
    let mut second_hub = HubStream::new();
    first_hub
        .register("controller-1", grants([session("sess.one")]))
        .expect("primo hub");
    second_hub
        .register("controller-1", grants([session("sess.two")]))
        .expect("secondo hub");

    publish(&mut first_journal, &event("evt.one", session("sess.one")));
    publish(&mut first_journal, &event("evt.other", session("sess.two")));
    publish(&mut second_journal, &event("evt.two", session("sess.two")));

    let first_snapshot = first_hub
        .snapshot(&first_journal, "controller-1")
        .expect("snapshot del primo hub");
    let second_snapshot = second_hub
        .snapshot(&second_journal, "controller-1")
        .expect("snapshot del secondo hub");
    assert_eq!(
        first_snapshot
            .events
            .iter()
            .map(|event| event.event_id.as_str())
            .collect::<Vec<_>>(),
        vec!["evt.one"]
    );
    assert_eq!(
        second_snapshot
            .events
            .iter()
            .map(|event| event.event_id.as_str())
            .collect::<Vec<_>>(),
        vec!["evt.two"]
    );

    // Un cursore di un hub non vale nell'altro, in nessuna direzione.
    assert!(matches!(
        second_hub
            .resume(&second_journal, "controller-1", &first_snapshot.cursor)
            .expect("risposta"),
        Resume::ResyncRequired {
            reason: ResyncReason::InvalidCursor
        }
    ));
    assert!(matches!(
        first_hub
            .resume(&first_journal, "controller-1", &second_snapshot.cursor)
            .expect("risposta"),
        Resume::ResyncRequired {
            reason: ResyncReason::InvalidCursor
        }
    ));
}

#[test]
fn d9_contract_10_an_expired_cursor_invents_nothing() {
    let scratch = Scratch::new();
    let mut journal = open_journal(&scratch.0.join("state"));
    let mut hub = HubStream::new();
    hub.register("controller-1", grants([Destination::hub()]))
        .expect("registrazione");
    publish(&mut journal, &event("evt.one", Destination::hub()));
    let snapshot = hub.snapshot(&journal, "controller-1").expect("snapshot");
    let poll = hub.poll(&journal, snapshot.stream, 10).expect("consegna");
    let cursor = poll.cursor.expect("cursore consegnato");
    publish(&mut journal, &event("evt.two", Destination::hub()));

    let _ = journal.snapshot().expect("snapshot del journal");
    let outcome = journal
        .retain(
            RetentionLimits {
                max_logical_bytes: 1,
                max_age: Duration::ZERO,
            },
            SystemTime::now(),
        )
        .expect("retention");
    assert!(matches!(outcome, RetentionOutcome::Advanced { .. }));

    let answer = hub
        .resume(&journal, "controller-1", &cursor)
        .expect("risposta");
    match answer {
        Resume::ResyncRequired {
            reason: ResyncReason::RetentionExpired,
        } => {}
        other => panic!("atteso retentionExpired, trovato {other:?}"),
    }
}

#[test]
fn d9_contract_20_a_reset_epoch_requires_a_new_snapshot() {
    let scratch = Scratch::new();
    let mut journal = open_journal(&scratch.0.join("state"));
    let mut hub = HubStream::new();
    hub.register("controller-1", grants([Destination::hub()]))
        .expect("registrazione");
    publish(&mut journal, &event("evt.one", Destination::hub()));
    let snapshot = hub.snapshot(&journal, "controller-1").expect("snapshot");

    journal.reset().expect("azzeramento del journal");

    let answer = hub
        .resume(&journal, "controller-1", &snapshot.cursor)
        .expect("risposta");
    match answer {
        Resume::ResyncRequired {
            reason: ResyncReason::EpochChanged,
        } => {}
        other => panic!("atteso epochChanged, trovato {other:?}"),
    }

    // Lo snapshot nuovo è l'unico percorso: nessun evento inventato.
    let fresh = hub.snapshot(&journal, "controller-1").expect("snapshot");
    assert!(fresh.events.is_empty());
}

#[test]
fn d9_contract_12_a_slow_client_resumes_without_loss() {
    let scratch = Scratch::new();
    let mut journal = open_journal(&scratch.0.join("state"));
    let mut hub = HubStream::new();
    hub.register("controller-1", grants([Destination::hub()]))
        .expect("registrazione");
    let snapshot = hub.snapshot(&journal, "controller-1").expect("snapshot");
    for index in 0..5 {
        publish(
            &mut journal,
            &event(&format!("evt.{index}"), Destination::hub()),
        );
    }

    let first = hub
        .poll(&journal, snapshot.stream, 1)
        .expect("prima consegna");
    assert_eq!(ids(&first.deliveries), vec!["evt.0"]);
    assert!(!first.up_to_date);
    let second = hub
        .poll(&journal, snapshot.stream, 1)
        .expect("seconda consegna");
    assert_eq!(ids(&second.deliveries), vec!["evt.1"]);
    assert!(!second.up_to_date);

    hub.disconnect(snapshot.stream).expect("disconnessione");
    let (_, _, deliveries) = resumed(
        hub.resume(&journal, "controller-1", &second.deliveries[0].cursor)
            .expect("ripresa"),
    );
    assert_eq!(
        ids(&deliveries),
        vec!["evt.2", "evt.3", "evt.4"],
        "nessun evento perso e nessuno ripetuto"
    );
    assert_eq!(deliveries[0].stream_seq, 1, "numerazione per connessione");

    let mut projection = Projection::default();
    for delivery in first
        .deliveries
        .iter()
        .chain(second.deliveries.iter())
        .chain(deliveries.iter())
    {
        projection.apply(delivery);
    }
    assert_eq!(projection.len(), 5);
}

#[test]
fn d9_contract_15_only_visible_events_advance_the_cursor() {
    let scratch = Scratch::new();
    let mut journal = open_journal(&scratch.0.join("state"));
    let mut hub = HubStream::new();
    hub.register("controller-1", grants([project("proj.one")]))
        .expect("registrazione");
    let snapshot = hub.snapshot(&journal, "controller-1").expect("snapshot");

    publish(&mut journal, &event("evt.one", project("proj.one")));
    publish(&mut journal, &event("evt.other-a", project("proj.two")));
    publish(&mut journal, &event("evt.two", project("proj.one")));
    publish(&mut journal, &event("evt.other-b", project("proj.two")));
    publish(&mut journal, &event("evt.other-c", project("proj.two")));

    let poll = hub.poll(&journal, snapshot.stream, 10).expect("consegna");
    assert_eq!(ids(&poll.deliveries), vec!["evt.one", "evt.two"]);
    assert_eq!(poll.deliveries[0].stream_seq, 1);
    assert_eq!(poll.deliveries[1].stream_seq, 2);
    assert!(poll.up_to_date);
    assert_eq!(
        poll.cursor.as_ref(),
        Some(&poll.deliveries[1].cursor),
        "il cursore avanza soltanto sull'ultimo evento visibile"
    );
}

#[test]
fn d9_contract_16_a_disconnect_replays_without_gaps() {
    let scratch = Scratch::new();
    let mut journal = open_journal(&scratch.0.join("state"));
    let mut hub = HubStream::new();
    hub.register("controller-1", grants([Destination::hub()]))
        .expect("registrazione");
    let snapshot = hub.snapshot(&journal, "controller-1").expect("snapshot");
    for index in 0..4 {
        publish(
            &mut journal,
            &event(&format!("evt.{index}"), Destination::hub()),
        );
    }

    let first = hub
        .poll(&journal, snapshot.stream, 2)
        .expect("prima consegna");
    assert_eq!(ids(&first.deliveries), vec!["evt.0", "evt.1"]);
    hub.disconnect(snapshot.stream).expect("disconnessione");

    let (stream, cursor, deliveries) = resumed(
        hub.resume(&journal, "controller-1", &first.deliveries[1].cursor)
            .expect("ripresa"),
    );
    assert_eq!(ids(&deliveries), vec!["evt.2", "evt.3"]);

    // Il silenzio successivo è confermato dal heartbeat con lo stesso cursore.
    let heartbeat = hub.heartbeat(&journal, stream).expect("battito");
    assert!(heartbeat.up_to_date);
    assert_eq!(heartbeat.cursor.as_ref(), Some(&cursor));
}

#[test]
fn d9_contract_17_a_heartbeat_confirms_silence_without_revealing() {
    let scratch = Scratch::new();
    let mut journal = open_journal(&scratch.0.join("state"));
    let mut hub = HubStream::new();
    hub.register("controller-1", grants([project("proj.one")]))
        .expect("registrazione");
    let snapshot = hub.snapshot(&journal, "controller-1").expect("snapshot");

    for index in 0..10 {
        publish(
            &mut journal,
            &event(&format!("evt.other-{index}"), project("proj.two")),
        );
    }
    let heartbeat = hub.heartbeat(&journal, snapshot.stream).expect("battito");
    assert!(heartbeat.up_to_date);
    assert_eq!(heartbeat.cursor.as_ref(), Some(&snapshot.cursor));

    publish(&mut journal, &event("evt.one", project("proj.one")));
    let heartbeat = hub.heartbeat(&journal, snapshot.stream).expect("battito");
    assert!(!heartbeat.up_to_date, "c'è un evento visibile oltre");
    assert_eq!(
        heartbeat.cursor.as_ref(),
        Some(&snapshot.cursor),
        "il battito non avanza il cursore"
    );

    let poll = hub.poll(&journal, snapshot.stream, 10).expect("consegna");
    assert_eq!(ids(&poll.deliveries), vec!["evt.one"]);
}

#[test]
fn d9_contract_18_expanded_grants_need_a_new_snapshot() {
    let scratch = Scratch::new();
    let mut journal = open_journal(&scratch.0.join("state"));
    let mut hub = HubStream::new();
    hub.register("controller-1", grants([project("proj.one")]))
        .expect("registrazione");
    let snapshot = hub.snapshot(&journal, "controller-1").expect("snapshot");
    publish(&mut journal, &event("evt.two-a", project("proj.two")));
    publish(&mut journal, &event("evt.two-b", project("proj.two")));
    let poll = hub.poll(&journal, snapshot.stream, 10).expect("consegna");
    assert!(poll.deliveries.is_empty());

    let change = hub
        .set_controller_grants(
            "controller-1",
            set_of([project("proj.one"), project("proj.two")]),
        )
        .expect("cambio dei grant");
    assert!(change.changed);
    assert_eq!(change.revision, 2);
    assert_eq!(change.closed, vec![snapshot.stream]);

    assert!(matches!(
        hub.poll(&journal, snapshot.stream, 10),
        Err(StreamError::Closed(CloseReason::GrantsChanged))
    ));
    assert!(matches!(
        hub.resume(&journal, "controller-1", &poll.cursor.expect("cursore"))
            .expect("risposta"),
        Resume::ResyncRequired {
            reason: ResyncReason::GrantsChanged
        }
    ));

    // Il nuovo snapshot comprende l'intero progetto aggiunto.
    let fresh = hub.snapshot(&journal, "controller-1").expect("snapshot");
    assert_eq!(
        fresh
            .events
            .iter()
            .map(|event| event.event_id.as_str())
            .collect::<Vec<_>>(),
        vec!["evt.two-a", "evt.two-b"]
    );
}

#[test]
fn d9_contract_19_reduced_grants_cut_content_reads_and_resume() {
    let scratch = Scratch::new();
    let mut journal = open_journal(&scratch.0.join("state"));
    let mut hub = HubStream::new();
    hub.register(
        "controller-1",
        grants([project("proj.one"), project("proj.two")]),
    )
    .expect("registrazione");
    let snapshot = hub.snapshot(&journal, "controller-1").expect("snapshot");
    publish(&mut journal, &event("evt.two-queued", project("proj.two")));
    hub.subscribe(snapshot.stream, project("proj.two"))
        .expect("sottoscrizione");

    let change = hub
        .set_controller_grants("controller-1", set_of([project("proj.one")]))
        .expect("riduzione");
    assert!(change.changed);
    assert_eq!(change.closed, vec![snapshot.stream]);
    assert!(matches!(
        hub.poll(&journal, snapshot.stream, 10),
        Err(StreamError::Closed(CloseReason::GrantsChanged))
    ));
    assert!(matches!(
        hub.subscribe(snapshot.stream, project("proj.two")),
        Err(StreamError::Closed(CloseReason::GrantsChanged))
    ));
    assert!(matches!(
        hub.check_read("controller-1", &project("proj.two")),
        Err(StreamError::PermissionDenied)
    ));
    hub.check_read("controller-1", &project("proj.one"))
        .expect("destinazione conservata");
    assert!(matches!(
        hub.resume(&journal, "controller-1", &snapshot.cursor)
            .expect("risposta"),
        Resume::ResyncRequired {
            reason: ResyncReason::GrantsChanged
        }
    ));

    // La proiezione nuova esclude la destinazione rimossa, anche per gli
    // eventi pubblicati dopo la riduzione.
    publish(&mut journal, &event("evt.two-late", project("proj.two")));
    publish(&mut journal, &event("evt.one", project("proj.one")));
    let fresh = hub.snapshot(&journal, "controller-1").expect("snapshot");
    assert_eq!(
        fresh
            .events
            .iter()
            .map(|event| event.event_id.as_str())
            .collect::<Vec<_>>(),
        vec!["evt.one"]
    );
    assert!(matches!(
        hub.subscribe(fresh.stream, project("proj.two")),
        Err(StreamError::PermissionDenied)
    ));
}

#[test]
fn d9_contract_21_a_forged_foreign_or_stale_cursor_delivers_nothing() {
    let scratch = Scratch::new();
    let mut journal = open_journal(&scratch.0.join("state"));
    let mut hub = HubStream::new();
    hub.register("controller-1", grants([Destination::hub()]))
        .expect("registrazione");
    publish(&mut journal, &event("evt.one", Destination::hub()));
    let snapshot = hub.snapshot(&journal, "controller-1").expect("snapshot");

    let forged = Cursor::from_token("c0000000000000000");
    assert!(matches!(
        hub.resume(&journal, "controller-1", &forged)
            .expect("risposta"),
        Resume::ResyncRequired {
            reason: ResyncReason::InvalidCursor
        }
    ));
    let other = Cursor::from_token("cffffffffffffffff");
    assert!(matches!(
        hub.resume(&journal, "controller-1", &other)
            .expect("risposta"),
        Resume::ResyncRequired {
            reason: ResyncReason::InvalidCursor
        }
    ));

    hub.set_controller_grants("controller-1", set_of([Destination::hub()]))
        .expect("invariato");
    publish(&mut journal, &event("evt.two", Destination::hub()));
    let stale = snapshot.cursor.clone();
    hub.set_controller_grants("controller-1", set_of([]))
        .expect("riduzione");
    match hub
        .resume(&journal, "controller-1", &stale)
        .expect("risposta")
    {
        Resume::ResyncRequired {
            reason: ResyncReason::GrantsChanged,
        } => {}
        other => panic!("atteso grantsChanged, trovato {other:?}"),
    }
}

#[test]
fn d9_tb_25_the_volume_of_other_projects_stays_hidden() {
    let scratch = Scratch::new();
    let mut journal = open_journal(&scratch.0.join("state"));
    let mut hub = HubStream::new();
    hub.register("controller-1", grants([project("proj.one")]))
        .expect("registrazione");
    let snapshot = hub.snapshot(&journal, "controller-1").expect("snapshot");

    for index in 0..64 {
        publish(
            &mut journal,
            &event(&format!("evt.other-{index}"), project("proj.two")),
        );
    }
    let heartbeat = hub.heartbeat(&journal, snapshot.stream).expect("battito");
    assert!(heartbeat.up_to_date);
    assert_eq!(
        heartbeat.cursor.as_ref(),
        Some(&snapshot.cursor),
        "nessun token nuovo per gli eventi non visibili"
    );
    let poll = hub.poll(&journal, snapshot.stream, 10).expect("consegna");
    assert!(poll.deliveries.is_empty());
    assert_eq!(poll.cursor.as_ref(), Some(&snapshot.cursor));

    publish(&mut journal, &event("evt.one", project("proj.one")));
    let poll = hub.poll(&journal, snapshot.stream, 10).expect("consegna");
    assert_eq!(ids(&poll.deliveries), vec!["evt.one"]);
    assert_eq!(
        poll.deliveries[0].stream_seq, 1,
        "la numerazione di consegna non conta gli eventi altrui"
    );
    assert_ne!(poll.deliveries[0].cursor.as_str(), snapshot.cursor.as_str());
}

#[test]
fn d9_records_of_other_domains_and_future_schemas_are_distinguished() {
    let scratch = Scratch::new();
    let mut journal = open_journal(&scratch.0.join("state"));
    let registry = br#"{"domain":"registry","schemaVersion":1,"event":{}}"#;
    journal.append(&[registry]).expect("record del registry");
    assert!(matches!(
        streaming::decode(registry),
        Ok(streaming::Decoded::Foreign)
    ));
    assert!(matches!(
        streaming::decode(br#"{"domain":"stream","schemaVersion":2,"event":{}}"#),
        Err(StreamError::UnsupportedSchema(2))
    ));

    let oversized = StreamEvent {
        event_id: StreamEventId::new("evt.big").expect("identificativo"),
        destination: Destination::hub(),
        project: None,
        payload: "x".repeat(64 * 1024),
    };
    assert!(matches!(
        streaming::publish(&mut journal, &oversized),
        Err(StreamError::TooLarge)
    ));
}
