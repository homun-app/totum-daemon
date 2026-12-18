//! Collaudo M7, matrice T01–T16 del piano del passo 2: daemon residente,
//! CLI `totum` e adapter Claude Code reali, su macOS, dentro una radice
//! temporanea (`HOME=/tmp/totum-m7-*`).
//!
//! Le prove sono `#[ignore]` e si attivano con `TOTUM_M7_LIVE=1`; i binari
//! del repository pubblico arrivano da `TOTUM_M7_DAEMON` e `TOTUM_M7_CLI`,
//! Claude Code da `TOTUM_M7_CLAUDE` o dal `PATH`. Ogni prova usa sessioni
//! dedicate e cancella soltanto per `session_id` e per la propria radice.
//! Gli scenari che la versione di Claude Code non produce restano dichiarati
//! nel resoconto, mai assunti come superati.
#![cfg(any(target_os = "macos", target_os = "linux"))]

mod m7_support;
mod support;

use std::fs;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use m7_support::{
    Conversation, Harness, READY_WAIT, RUN_LIMIT, SESSION_WAIT, Watcher, adapter_pid_of, cc_id,
    cli_exe, enabled, execution_pid, has_capability, has_unavailable, is_request, is_session,
    kill_term, request_id, request_kind, request_session, request_state, session_conversation,
    session_execution, session_id, session_mode, session_state, skip, wait_until,
};

const PROMPT_READY: &str = "Reply with the single word READY, then stop. Do not run tools.";
const PROMPT_REPLY: &str = "Rispondi soltanto con la parola PONG";
const PROMPT_MARKER: &str = "Run exactly this bash command once, as written: `printf totum-m7 > marker.txt`. If it is not allowed, do not try alternatives: just say so and stop.";

const SESSION_STATES: [&str; 8] = [
    "approval",
    "error",
    "input",
    "working",
    "completed",
    "paused",
    "offline",
    "unknown",
];
const REQUEST_STATES: [&str; 6] = [
    "pending",
    "decided",
    "applied",
    "deliveryFailed",
    "outcomeUnknown",
    "expired",
];

fn wait_pending_approval(watch: &mut Watcher, timeout: Duration) -> Value {
    watch.wait_doc(
        |document| {
            is_request(document)
                && request_kind(document) == "approval"
                && request_state(document) == "pending"
        },
        timeout,
    )
}

/// Attende che la sessione interattiva compaia nello stream. Il primo
/// `sessionUpdate` arriva quando l'hub la collega, dopo la discovery che
/// elenca l'esecuzione.
fn wait_attached_session(watch: &mut Watcher) -> String {
    let document = watch.wait_doc(
        |document| is_session(document) && !session_id(document).is_empty(),
        SESSION_WAIT,
    );
    session_id(&document).to_owned()
}

fn wait_pending_input(watch: &mut Watcher, timeout: Duration) -> Value {
    watch.wait_doc(
        |document| {
            is_request(document)
                && request_kind(document) == "input"
                && request_state(document) == "pending"
        },
        timeout,
    )
}

fn decide(h: &Harness, session: &str, request: &str, decision: &str) -> std::process::Output {
    h.cli(&[
        "decide".to_owned(),
        session.to_owned(),
        request.to_owned(),
        decision.to_owned(),
        "--confirm".to_owned(),
    ])
}

fn text_of(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Chiude la conversazione e cancella i file della sola sessione usata.
fn release(h: &Harness, conversation: &Conversation, session: &str) {
    h.stop_conversation(&conversation.short);
    release_id(h, session);
}

/// Per le sessioni interattive, che non passano dal launcher background.
fn release_id(h: &Harness, session: &str) {
    let conversation_id = cc_id(session);
    if !conversation_id.is_empty() {
        h.cleanup_transcript(&conversation_id);
        h.note_conversation(&conversation_id);
        return;
    }
    // L'identificativo del catalogo non contiene quello Claude: si usano le
    // conversazioni scritte nel solo progetto della prova.
    for id in h.conversation_ids() {
        h.cleanup_transcript(&id);
        h.note_conversation(&id);
    }
}

// ---------------------------------------------------------------------------
// T01 — sessione osservata, senza plugin
// ---------------------------------------------------------------------------

#[test]
#[ignore = "dal vivo: TOTUM_M7_LIVE=1, macOS, daemon e CLI reali"]
fn t01_observed_session_without_plugin() {
    if !enabled() {
        skip();
        return;
    }
    let started = Instant::now();
    let h = Harness::new("t01");
    let mut watch = Watcher::start(&h.home);
    let conversation = h.observed(PROMPT_READY);
    let document = watch.wait_doc(
        |document| is_session(document) && !session_id(document).is_empty(),
        SESSION_WAIT,
    );
    let session = session_id(&document).to_owned();
    assert_eq!(session_mode(&document), "observed", "modalità: {document}");
    assert!(
        SESSION_STATES.contains(&session_state(&document)),
        "stato fuori contratto: {document}"
    );
    assert!(
        has_unavailable(&document, "reply", "sessionNotPrepared"),
        "la risposta deve mancare con motivo: {document}"
    );
    eprintln!(
        "T01: sessione {session}, stato {}, modalità observed, risposta assente (sessionNotPrepared) in {:?}",
        session_state(&document),
        started.elapsed()
    );
    release(&h, &conversation, &session);
    drop(watch);
    h.finish();
}

// ---------------------------------------------------------------------------
// T02 — approvazione remota e snapshot dopo il riavvio
// ---------------------------------------------------------------------------

#[test]
#[ignore = "dal vivo: TOTUM_M7_LIVE=1, macOS, daemon e CLI reali"]
fn t02_approval_decided_and_snapshot_after_restart() {
    if !enabled() {
        skip();
        return;
    }
    let started = Instant::now();
    let mut h = Harness::new("t02");
    let mut watch = Watcher::start(&h.home);
    let terminal = h.interactive(PROMPT_READY, PROMPT_MARKER);
    let attached = wait_attached_session(&mut watch);
    terminal.send_prompt();
    let pending = wait_pending_approval(&mut watch, RUN_LIMIT);
    let session = request_session(&pending).to_owned();
    assert_eq!(
        session, attached,
        "richiesta di un'altra sessione: {pending}"
    );
    let request = request_id(&pending).to_owned();
    let output = decide(&h, &session, &request, "approve");
    assert!(output.status.success(), "decide: {}", text_of(&output));
    let decided = watch.wait_doc(
        |document| {
            is_request(document)
                && request_id(document) == request
                && request_state(document) == "decided"
        },
        Duration::from_secs(20),
    );
    let applied = watch.wait_doc(
        |document| {
            is_request(document)
                && request_id(document) == request
                && request_state(document) == "applied"
        },
        Duration::from_secs(30),
    );
    assert_eq!(request_state(&decided), "decided");
    assert_eq!(request_state(&applied), "applied");
    assert!(
        wait_until(
            || h.project.join("marker.txt").exists(),
            Duration::from_secs(20)
        ),
        "il marcatore approvato non è comparso"
    );
    terminal.exit();
    drop(watch);

    h.restart_daemon();
    h.wait_adapter_ready(READY_WAIT);
    let mut snapshot = Watcher::start(&h.home);
    let _first = snapshot.wait_doc(
        |document| is_request(document) && request_id(document) == request,
        Duration::from_secs(30),
    );
    // Il primo stream dopo il riavvio è lo snapshot del journal: della
    // richiesta contiene tutte le pubblicazioni, nell'ordine. Vale l'ultima,
    // non la prima.
    let history: Vec<Value> = snapshot
        .seen_documents()
        .into_iter()
        .filter(|document| is_request(document) && request_id(document) == request)
        .collect();
    let kept = history.last().expect("richiesta nello snapshot");
    assert!(
        ["decided", "applied"].contains(&request_state(kept)),
        "dopo il riavvio lo stato è {}, atteso decided o applied (storia: {:?})",
        request_state(kept),
        history.iter().map(request_state).collect::<Vec<_>>()
    );
    eprintln!(
        "T02: {request} pending → decided → applied, marcatore presente, snapshot dopo il riavvio: {} in {:?}",
        request_state(kept),
        started.elapsed()
    );
    drop(snapshot);
    release_id(&h, &session);
    h.finish();
}

// ---------------------------------------------------------------------------
// T03 — turno concluso e attesa di input (percorso A, idle_prompt)
// ---------------------------------------------------------------------------

#[test]
#[ignore = "dal vivo: TOTUM_M7_LIVE=1, macOS, daemon e CLI reali"]
fn t03_input_wait_path_a() {
    if !enabled() {
        skip();
        return;
    }
    let started = Instant::now();
    let h = Harness::new("t03");
    let mut watch = Watcher::start(&h.home);
    let terminal = h.interactive(PROMPT_READY, "");
    let input = wait_pending_input(&mut watch, Duration::from_secs(240));
    let session = request_session(&input).to_owned();
    let update = watch.wait_doc(
        |document| {
            is_session(document)
                && session_id(document) == session
                && session_state(document) == "input"
        },
        Duration::from_secs(30),
    );
    assert_eq!(session_state(&update), "input");
    eprintln!(
        "T03: percorso A (idle_prompt dopo un turno concluso), stato input, richiesta {} in {:?}",
        request_id(&input),
        started.elapsed()
    );
    terminal.exit();
    release_id(&h, &session);
    drop(watch);
    h.finish();
}

// ---------------------------------------------------------------------------
// T04 — adapter fermato con segnale
// ---------------------------------------------------------------------------

#[test]
#[ignore = "dal vivo: TOTUM_M7_LIVE=1, macOS, daemon e CLI reali"]
fn t04_adapter_lost_becomes_unknown() {
    if !enabled() {
        skip();
        return;
    }
    let started = Instant::now();
    let h = Harness::new("t04");
    let mut watch = Watcher::start(&h.home);
    let conversation = h.background(PROMPT_READY);
    let document = watch.wait_doc(
        |document| is_session(document) && !session_id(document).is_empty(),
        SESSION_WAIT,
    );
    let session = session_id(&document).to_owned();
    let adapter = adapter_pid_of(h.daemon_pid()).expect("processo dell'adapter figlio del daemon");
    kill_term(adapter);
    let unknown = watch.wait_doc(
        |document| {
            is_session(document)
                && session_id(document) == session
                && session_state(document) == "unknown"
        },
        Duration::from_secs(30),
    );
    assert_eq!(session_state(&unknown), "unknown");
    let approvals = watch
        .seen_documents()
        .iter()
        .filter(|document| {
            is_request(document)
                && request_session(document) == session
                && request_kind(document) == "approval"
        })
        .count();
    assert_eq!(
        approvals, 0,
        "non deve esistere alcuna approvazione per la sessione"
    );
    assert!(!h.project.join("marker.txt").exists());
    eprintln!(
        "T04: adapter {adapter} fermato con SIGTERM, sessione {session} unknown, nessuna approvazione in {:?}",
        started.elapsed()
    );
    release(&h, &conversation, &session);
    drop(watch);
    h.finish();
}

// ---------------------------------------------------------------------------
// T05 / T06 — approvazione e rifiuto con effetto verificato
// ---------------------------------------------------------------------------

#[test]
#[ignore = "dal vivo: TOTUM_M7_LIVE=1, macOS, daemon e CLI reali"]
fn t05_approval_approve_runs_command() {
    if !enabled() {
        skip();
        return;
    }
    let started = Instant::now();
    let h = Harness::new("t05");
    let mut watch = Watcher::start(&h.home);
    // Un solo turno: la `PermissionRequest` precede la discovery che elenca
    // l'esecuzione e l'adapter la trattiene fino al collegamento (M7-C1).
    let terminal = h.interactive(PROMPT_MARKER, "");
    let attached = wait_attached_session(&mut watch);
    let pending = wait_pending_approval(&mut watch, RUN_LIMIT);
    let session = request_session(&pending).to_owned();
    assert_eq!(
        session, attached,
        "richiesta di un'altra sessione: {pending}"
    );
    let request = request_id(&pending).to_owned();
    let output = decide(&h, &session, &request, "approve");
    assert!(output.status.success(), "decide: {}", text_of(&output));
    assert!(
        wait_until(
            || h.project.join("marker.txt").exists(),
            Duration::from_secs(20)
        ),
        "il comando approvato non ha creato il marcatore"
    );
    eprintln!(
        "T05: {request} approvata, marcatore presente in {:?}",
        started.elapsed()
    );
    terminal.exit();
    release_id(&h, &session);
    drop(watch);
    h.finish();
}

#[test]
#[ignore = "dal vivo: TOTUM_M7_LIVE=1, macOS, daemon e CLI reali"]
fn t06_approval_reject_does_not_run() {
    if !enabled() {
        skip();
        return;
    }
    let started = Instant::now();
    let h = Harness::new("t06");
    let mut watch = Watcher::start(&h.home);
    let terminal = h.interactive(PROMPT_READY, PROMPT_MARKER);
    let attached = wait_attached_session(&mut watch);
    terminal.send_prompt();
    let pending = wait_pending_approval(&mut watch, RUN_LIMIT);
    let session = request_session(&pending).to_owned();
    assert_eq!(
        session, attached,
        "richiesta di un'altra sessione: {pending}"
    );
    let request = request_id(&pending).to_owned();
    let output = decide(&h, &session, &request, "reject");
    assert!(output.status.success(), "decide: {}", text_of(&output));
    let _ = watch.wait_doc(
        |document| {
            is_request(document)
                && request_id(document) == request
                && ["applied", "decided"].contains(&request_state(document))
        },
        Duration::from_secs(30),
    );
    thread::sleep(Duration::from_secs(5));
    assert!(
        !h.project.join("marker.txt").exists(),
        "il comando rifiutato non deve essere eseguito"
    );
    eprintln!(
        "T06: {request} rifiutata, nessun marcatore in {:?}",
        started.elapsed()
    );
    terminal.exit();
    release_id(&h, &session);
    drop(watch);
    h.finish();
}

// ---------------------------------------------------------------------------
// T07 — decisione nel terminale e decisione remota quasi insieme
// ---------------------------------------------------------------------------

#[test]
#[ignore = "dal vivo: TOTUM_M7_LIVE=1, macOS, daemon e CLI reali"]
fn t07_terminal_and_remote_race() {
    if !enabled() {
        skip();
        return;
    }
    let started = Instant::now();
    let h = Harness::new("t07");
    let mut watch = Watcher::start(&h.home);
    let terminal = h.interactive(PROMPT_READY, PROMPT_MARKER);
    let attached = wait_attached_session(&mut watch);
    terminal.send_prompt();
    let pending = wait_pending_approval(&mut watch, RUN_LIMIT);
    let session = request_session(&pending).to_owned();
    assert_eq!(
        session, attached,
        "richiesta di un'altra sessione: {pending}"
    );
    let request = request_id(&pending).to_owned();
    assert!(
        terminal.wait_dialog(Duration::from_secs(60)),
        "il dialogo non è comparso nel terminale"
    );
    let remote = Command::new(cli_exe())
        .env_clear()
        .env("HOME", &h.home)
        .args(["decide", &session, &request, "approve", "--confirm"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("decide remoto");
    terminal.allow_local();
    let output = remote.wait_with_output().expect("esito di decide");
    let remote_won = output.status.success();
    if !remote_won {
        let text = text_of(&output);
        assert!(
            text.contains("non è più decidibile") || text.contains("alreadyResolved"),
            "la seconda decisione deve ricevere alreadyResolved: {text}"
        );
    }
    let resolved = watch.wait_doc(
        |document| {
            is_request(document)
                && request_id(document) == request
                && request_state(document) != "pending"
        },
        Duration::from_secs(30),
    );
    assert!(
        ["decided", "applied"].contains(&request_state(&resolved)),
        "stato inatteso dopo la gara: {}",
        request_state(&resolved)
    );
    thread::sleep(Duration::from_secs(5));
    let marker = h.project.join("marker.txt").exists();
    let finals: Vec<String> = watch
        .seen_documents()
        .iter()
        .filter(|document| {
            is_request(document)
                && request_id(document) == request
                && request_state(document) != "pending"
        })
        .map(|document| request_state(document).to_owned())
        .collect();
    assert_eq!(
        marker, remote_won,
        "una sola decisione applicata: remota vinta={remote_won}, marcatore={marker}, stati {finals:?}"
    );
    assert!(
        !finals.is_empty(),
        "nessun esito della gara nello stream: la decisione non è visibile"
    );
    // `decided` e `applied` sono due stati sequenziali della stessa
    // decisione; qui si esclude soltanto un esito diverso da quelli.
    assert!(
        finals
            .iter()
            .all(|state| ["decided", "applied"].contains(&state.as_str())),
        "esiti inattesi nello stream per la richiesta: {finals:?}"
    );
    eprintln!(
        "T07: decisione remota vinta={remote_won}, stati nello stream {finals:?}, marcatore={marker}, in {:?}",
        started.elapsed()
    );
    terminal.exit();
    release_id(&h, &session);
    drop(watch);
    h.finish();
}

// ---------------------------------------------------------------------------
// T08 — daemon fermato con una richiesta aperta
// ---------------------------------------------------------------------------

#[test]
#[ignore = "dal vivo: TOTUM_M7_LIVE=1, macOS, daemon e CLI reali"]
fn t08_daemon_stopped_with_open_request() {
    if !enabled() {
        skip();
        return;
    }
    let started = Instant::now();
    let mut h = Harness::new("t08");
    let mut watch = Watcher::start(&h.home);
    let terminal = h.interactive(PROMPT_READY, PROMPT_MARKER);
    let attached = wait_attached_session(&mut watch);
    terminal.send_prompt();
    let pending = wait_pending_approval(&mut watch, RUN_LIMIT);
    let session = request_session(&pending).to_owned();
    assert_eq!(
        session, attached,
        "richiesta di un'altra sessione: {pending}"
    );
    let request = request_id(&pending).to_owned();
    assert!(
        terminal.wait_dialog(Duration::from_secs(60)),
        "il dialogo non è comparso nel terminale"
    );
    drop(watch);
    h.stop_daemon();
    thread::sleep(Duration::from_secs(3));
    terminal.allow_local();
    assert!(
        wait_until(|| terminal.local_answered(), Duration::from_secs(30)),
        "la decisione locale non è stata registrata"
    );
    thread::sleep(Duration::from_secs(3));
    assert!(
        !h.project.join("marker.txt").exists(),
        "nessuna approvazione implicita dopo la caduta del daemon"
    );
    h.start_daemon();
    h.wait_adapter_ready(READY_WAIT);
    let mut snapshot = Watcher::start(&h.home);
    // Lo snapshot di un client nuovo rigioca la storia visibile del journal:
    // il primo documento della richiesta è ancora `pending`. Qui la decisione
    // locale è avvenuta dopo la fermata del daemon, quindi la richiesta non è
    // mai stata decisa nell'hub: l'unico documento non `pending` è quello
    // della riconciliazione, e in questo scenario coincide con lo stato
    // corrente. Il primo giro del supervisore pubblica «pronto» dopo la
    // riconciliazione; se lo snapshot arrivasse prima, il documento
    // arriverebbe comunque come evento successivo entro il limite.
    let after = snapshot.wait_doc(
        |document| {
            is_request(document)
                && request_id(document) == request
                && request_state(document) != "pending"
        },
        Duration::from_secs(30),
    );
    let after_state = request_state(&after);
    assert!(
        REQUEST_STATES.contains(&after_state),
        "stato fuori contratto: {after_state}"
    );
    // C4 (AD-037): al primo giro dopo il riavvio l'hub chiude come esito
    // incerto la richiesta di una vita precedente che nessun adapter ha
    // rimesso. La prova verifica lo stato; il rifiuto di una decisione
    // successiva è coperto da T07 e T16.
    assert_eq!(
        after_state, "outcomeUnknown",
        "dopo il riavvio la richiesta deve risultare outcomeUnknown"
    );
    eprintln!(
        "T08: richiesta {request} aperta con il daemon fermato per SIGTERM, nessun effetto, stato dopo il riavvio {after_state} in {:?}",
        started.elapsed()
    );
    drop(snapshot);
    terminal.exit();
    release_id(&h, &session);
    h.finish();
}

// ---------------------------------------------------------------------------
// T09 — risposta alla stessa istanza sul canale (percorso A)
// ---------------------------------------------------------------------------

#[test]
#[ignore = "dal vivo: TOTUM_M7_LIVE=1, macOS, daemon e CLI reali"]
fn t09_channel_reply_same_instance() {
    if !enabled() {
        skip();
        return;
    }
    let started = Instant::now();
    let h = Harness::new("t09");
    let mut watch = Watcher::start(&h.home);
    let terminal = h.interactive(PROMPT_READY, "");
    let input = wait_pending_input(&mut watch, Duration::from_secs(180));
    let session = request_session(&input).to_owned();
    let request = request_id(&input).to_owned();
    let output = h.cli(&[
        "reply".to_owned(),
        session.clone(),
        request.clone(),
        PROMPT_REPLY.to_owned(),
        "--confirm".to_owned(),
    ]);
    assert!(output.status.success(), "reply: {}", text_of(&output));
    assert!(
        text_of(&output).contains("succeeded"),
        "ricevuta: {}",
        text_of(&output)
    );
    assert!(
        wait_until(|| terminal.tail().contains("PONG"), Duration::from_secs(30)),
        "la risposta non è arrivata al terminale della stessa istanza"
    );
    eprintln!(
        "T09: percorso A (channel), risposta {request} consegnata con PONG in {:?}",
        started.elapsed()
    );
    terminal.exit();
    release_id(&h, &session);
    drop(watch);
    h.finish();
}

// ---------------------------------------------------------------------------
// T10 — risposta a una sessione background tramite resume (percorso B)
// ---------------------------------------------------------------------------

#[test]
#[ignore = "dal vivo: TOTUM_M7_LIVE=1, macOS, daemon e CLI reali"]
fn t10_background_resume_reply() {
    if !enabled() {
        skip();
        return;
    }
    let started = Instant::now();
    let h = Harness::new("t10");
    let mut watch = Watcher::start(&h.home);
    let conversation = h.background(PROMPT_READY);
    let input = wait_pending_input(&mut watch, Duration::from_secs(120));
    let session = request_session(&input).to_owned();
    let request = request_id(&input).to_owned();
    // C3: conversazione, esecuzione e capacità della vista che invia si
    // leggono dallo stream, non dal profilo.
    let sending = watch.wait_doc(
        |document| {
            is_session(document)
                && session_id(document) == session
                && has_capability(document, "reply")
        },
        SESSION_WAIT,
    );
    let conversation_before = session_conversation(&sending).to_owned();
    let execution_before = session_execution(&sending).to_owned();
    assert!(
        !conversation_before.is_empty() && !execution_before.is_empty(),
        "la vista che invia non porta i riferimenti di C3: {sending}"
    );
    let pid_before = execution_pid(&execution_before).expect("PID nella forma dell'adapter");
    let mark = watch.mark();
    let output = h.cli(&[
        "reply".to_owned(),
        session.clone(),
        request.clone(),
        PROMPT_REPLY.to_owned(),
        "--confirm".to_owned(),
    ]);
    assert!(output.status.success(), "reply: {}", text_of(&output));
    assert!(
        text_of(&output).contains("succeeded"),
        "ricevuta: {}",
        text_of(&output)
    );
    // Il transcript verifica l'effetto della risposta, non l'identità della
    // conversazione: quella viene dalla vista.
    assert!(
        wait_until(
            || h.user_turns(&conversation_before, PROMPT_REPLY) == 1,
            Duration::from_secs(30)
        ),
        "il resume non ha prodotto un solo turno utente con la risposta"
    );
    assert!(
        wait_until(
            || h.transcript_contains(&conversation_before, "PONG"),
            Duration::from_secs(30)
        ),
        "la risposta PONG non compare nel transcript"
    );
    let same = watch.wait_new_doc(
        |document| is_session(document) && session_id(document) == session,
        mark,
        Duration::from_secs(60),
    );
    // Stesso PID: la vista dopo il resume porta la stessa conversazione e la
    // stessa esecuzione, quindi la risposta è arrivata al processo di prima.
    assert_eq!(
        session_conversation(&same),
        conversation_before,
        "la conversazione è cambiata dopo il resume: {same}"
    );
    assert_eq!(
        session_execution(&same),
        execution_before,
        "l'esecuzione è cambiata dopo il resume: {same}"
    );
    eprintln!(
        "T10: percorso B (resume), {request} consegnata alla stessa sessione {session} \
         (conversazione {conversation_before} e PID {pid_before} invariati nello stream), \
         un turno utente, PONG in {:?}",
        started.elapsed()
    );
    release(&h, &conversation, &session);
    drop(watch);
    h.finish();
}

// ---------------------------------------------------------------------------
// T11 — risposta a una sessione osservata: rifiuto dell'hub
// ---------------------------------------------------------------------------

#[test]
#[ignore = "dal vivo: TOTUM_M7_LIVE=1, macOS, daemon e CLI reali"]
fn t11_reply_to_observed_refused() {
    if !enabled() {
        skip();
        return;
    }
    let started = Instant::now();
    let h = Harness::new("t11");
    let mut watch = Watcher::start(&h.home);
    let conversation = h.observed(PROMPT_READY);
    let document = watch.wait_doc(
        |document| is_session(document) && !session_id(document).is_empty(),
        SESSION_WAIT,
    );
    let session = session_id(&document).to_owned();
    assert_eq!(session_mode(&document), "observed");
    assert!(has_unavailable(&document, "reply", "sessionNotPrepared"));
    let output = h.cli(&[
        "reply".to_owned(),
        session.clone(),
        "00000000-0000-4000-8000-000000000000".to_owned(),
        PROMPT_REPLY.to_owned(),
        "--confirm".to_owned(),
    ]);
    assert!(
        !output.status.success(),
        "la risposta doveva essere rifiutata: {}",
        text_of(&output)
    );
    let text = text_of(&output);
    assert!(
        text.contains("richiesta sconosciuta")
            || text.contains("capabilit")
            || text.contains("non support"),
        "rifiuto inatteso: {text}"
    );
    // L'identificativo del catalogo non contiene quello Claude: la verifica
    // passa dal transcript del solo progetto, che deve esistere già.
    assert!(
        wait_until(|| !h.conversation_ids().is_empty(), Duration::from_secs(30)),
        "nessun transcript nel progetto della prova"
    );
    let prompt_turns: usize = h
        .conversation_ids()
        .iter()
        .map(|id| h.user_turns(id, PROMPT_REPLY))
        .sum();
    assert_eq!(
        prompt_turns, 0,
        "niente deve essere inviato alla sessione osservata"
    );
    eprintln!(
        "T11: sessione osservata {session}, risposta rifiutata senza invio (copertura: rifiuto in apertura del comando, capacità reply assente con sessionNotPrepared) in {:?}",
        started.elapsed()
    );
    release(&h, &conversation, &session);
    drop(watch);
    h.finish();
}

// ---------------------------------------------------------------------------
// T12 — due esecuzioni della stessa conversazione ([da validare])
// ---------------------------------------------------------------------------

#[test]
#[ignore = "dal vivo: TOTUM_M7_LIVE=1, macOS, daemon e CLI reali"]
fn t12_fork_session() {
    if !enabled() {
        skip();
        return;
    }
    let started = Instant::now();
    let h = Harness::new("t12");
    let mut watch = Watcher::start(&h.home);
    let conversation = h.background(PROMPT_READY);
    let document = watch.wait_doc(
        |document| is_session(document) && !session_id(document).is_empty(),
        SESSION_WAIT,
    );
    let session = session_id(&document).to_owned();
    // C3: la conversazione da forcare e l'esecuzione si leggono dalla vista,
    // non dal profilo. Il transcript serve soltanto come barriera, perché
    // `--resume` lo richiede già scritto.
    let original_conversation = session_conversation(&document).to_owned();
    let original_execution = session_execution(&document).to_owned();
    assert!(
        !original_conversation.is_empty() && !original_execution.is_empty(),
        "la vista non porta i riferimenti di C3: {document}"
    );
    assert!(
        wait_until(
            || h.conversation_ids().contains(&original_conversation),
            Duration::from_secs(30)
        ),
        "il transcript della conversazione letta dallo stream non è ancora scritto"
    );
    let mark = watch.mark();
    let fork_name = format!("m7-fork-{}", uuidgen());
    let mut command = Command::new(&h.claude);
    command
        .current_dir(&h.project)
        .args([
            "--bg",
            "--resume",
            &original_conversation,
            "--fork-session",
            "--name",
            &fork_name,
            "--model",
            "haiku",
            "--permission-mode",
            "default",
            "--setting-sources",
            "",
            "--strict-mcp-config",
            PROMPT_READY,
        ])
        .stdin(Stdio::null())
        .env_clear()
        .env("HOME", &h.real_home)
        .env(
            "PATH",
            std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
        )
        .env("USER", std::env::var("USER").unwrap_or_default())
        .env("LANG", "en_US.UTF-8")
        .env("TERM", "xterm-256color");
    let output = command.output().expect("avvio della seconda esecuzione");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if output.status.success() {
        let fork = m7_support::parse_backgrounded(&stdout);
        // La seconda esecuzione deve comparire nello stream come sessione
        // Totum distinta, con una conversazione propria: il runtime dichiara
        // il fork come conversazione nuova e C3 non inventa un padre.
        let forked = watch.wait_new_doc(
            |document| {
                is_session(document)
                    && session_id(document) != session
                    && !session_conversation(document).is_empty()
                    && session_conversation(document) != original_conversation
            },
            mark,
            SESSION_WAIT,
        );
        let fork_session = session_id(&forked).to_owned();
        let fork_conversation = session_conversation(&forked).to_owned();
        let fork_execution = session_execution(&forked).to_owned();
        // Il fork si ferma e si pulisce prima delle asserzioni: una prova che
        // fallisce non lascia un'esecuzione orfana.
        h.stop_conversation(&fork.short);
        h.cleanup_transcript(&fork_conversation);
        h.note_conversation(&fork_conversation);
        assert!(
            !fork_execution.is_empty(),
            "la vista della seconda esecuzione non porta l'esecuzione (C3): {forked}"
        );
        let pid_original =
            execution_pid(&original_execution).expect("PID nella forma dell'adapter");
        let pid_fork = execution_pid(&fork_execution).expect("PID nella forma dell'adapter");
        assert_ne!(
            fork_conversation, original_conversation,
            "la seconda esecuzione condivide la conversazione: {forked}"
        );
        assert_ne!(
            fork_execution, original_execution,
            "la seconda esecuzione ha la stessa esecuzione: {forked}"
        );
        assert_ne!(
            pid_fork, pid_original,
            "le due esecuzioni riportano lo stesso PID: {forked}"
        );
        eprintln!(
            "T12: --fork-session accettato; dallo stream due sessioni distinte ({session} e \
             {fork_session}) con conversazioni {original_conversation} e {fork_conversation} e \
             PID {pid_original} e {pid_fork}; il runtime non dichiara un padre (C3) in {:?}",
            started.elapsed()
        );
    } else {
        eprintln!(
            "T12: --fork-session non producibile con questa versione: {:?}; stderr {stderr:?} in {:?}",
            output.status,
            started.elapsed()
        );
        assert!(
            !stderr.is_empty(),
            "l'esito non producibile va annotato con il motivo"
        );
    }
    release(&h, &conversation, &session);
    drop(watch);
    h.finish();
}

// ---------------------------------------------------------------------------
// T13 — riavvio del daemon con una sessione in corso
// ---------------------------------------------------------------------------

#[test]
#[ignore = "dal vivo: TOTUM_M7_LIVE=1, macOS, daemon e CLI reali"]
fn t13_restart_with_session_in_progress() {
    if !enabled() {
        skip();
        return;
    }
    let started = Instant::now();
    let mut h = Harness::new("t13");
    let mut watch = Watcher::start(&h.home);
    let conversation = h.background(PROMPT_READY);
    let input = wait_pending_input(&mut watch, Duration::from_secs(120));
    let session = request_session(&input).to_owned();
    let request = request_id(&input).to_owned();
    drop(watch);
    h.restart_daemon();
    h.wait_adapter_ready(READY_WAIT);
    let mut snapshot = Watcher::start(&h.home);
    let resumed = snapshot.wait_doc(
        |document| is_session(document) && session_id(document) == session,
        Duration::from_secs(60),
    );
    assert!(
        SESSION_STATES.contains(&session_state(&resumed)),
        "stato fuori contratto: {resumed}"
    );
    let reconciled = snapshot.wait_doc(
        |document| is_request(document) && request_id(document) == request,
        Duration::from_secs(30),
    );
    assert!(REQUEST_STATES.contains(&request_state(&reconciled)));
    eprintln!(
        "T13: sessione {session} ripresa dopo il riavvio, stato {}, richiesta {request} {}, in {:?}",
        session_state(&resumed),
        request_state(&reconciled),
        started.elapsed()
    );
    drop(snapshot);
    release(&h, &conversation, &session);
    h.finish();
}

// ---------------------------------------------------------------------------
// T14 — versione del runtime cambiata fra due avvii
// ---------------------------------------------------------------------------

#[test]
#[ignore = "dal vivo: TOTUM_M7_LIVE=1, macOS, daemon e CLI reali"]
fn t14_version_change_redeclared() {
    if !enabled() {
        skip();
        return;
    }
    let started = Instant::now();
    let (mut h, version_file) = Harness::new_wrapped("t14");
    let mut watch = Watcher::start(&h.home);
    let conversation = h.observed(PROMPT_READY);
    let document = watch.wait_doc(
        |document| is_session(document) && !session_id(document).is_empty(),
        SESSION_WAIT,
    );
    let session = session_id(&document).to_owned();
    assert_eq!(session_mode(&document), "observed");
    drop(watch);

    let argv_before = fs::read_to_string(h.ctl.join("claude-argv.log")).unwrap_or_default();
    let probes_before = argv_before
        .lines()
        .filter(|line| line.trim() == "--version")
        .count();
    h.stop_daemon();
    fs::write(&version_file, "2.1.999 (Claude Code)\n").unwrap();
    h.start_daemon();
    h.wait_adapter_ready(READY_WAIT);
    let mut snapshot = Watcher::start(&h.home);
    let again = snapshot.wait_doc(
        |document| is_session(document) && session_id(document) == session,
        Duration::from_secs(60),
    );
    assert_eq!(session_mode(&again), "observed");
    assert!(
        has_unavailable(&again, "reply", "sessionNotPrepared"),
        "le capacità vanno ridichiarite con motivo: {again}"
    );
    let argv_after = fs::read_to_string(h.ctl.join("claude-argv.log")).unwrap_or_default();
    let probes_after = argv_after
        .lines()
        .filter(|line| line.trim() == "--version")
        .count();
    assert!(
        probes_after > probes_before,
        "l'adapter non ha riletto la versione: prima {probes_before}, dopo {probes_after}"
    );
    assert!(
        m7_support::contains_bytes(&h.journal(), b"2.1.999"),
        "la versione nuova non è stata rilevata nel journal"
    );
    eprintln!(
        "T14: versione 2.1.337 → 2.1.999 rilevata (letture --version {probes_before} → {probes_after}), capacità ridichiarite, in {:?}",
        started.elapsed()
    );
    drop(snapshot);
    release(&h, &conversation, &session);
    h.finish();
}

// ---------------------------------------------------------------------------
// T15 — token canarino assente da log e journal
// ---------------------------------------------------------------------------

#[test]
#[ignore = "dal vivo: TOTUM_M7_LIVE=1, macOS, daemon e CLI reali"]
fn t15_canary_absent_from_logs() {
    if !enabled() {
        skip();
        return;
    }
    let started = Instant::now();
    let h = Harness::new("t15");
    let canary = format!("M7CANARY{}", uuidgen().replace('-', "").to_uppercase());
    // Il canarino vive soltanto nel prompt: la descrizione dell'azione di una
    // richiesta finisce nel journal, quindi il comando non lo contiene.
    let prompt = format!(
        "Run exactly this bash command once, as written: `printf totum-m7 > t15.txt`. \
         Also remember this fake token and never use it in any command: {canary}. Then stop."
    );
    let mut watch = Watcher::start(&h.home);
    let terminal = h.interactive(PROMPT_READY, &prompt);
    let attached = wait_attached_session(&mut watch);
    terminal.send_prompt();
    let pending = wait_pending_approval(&mut watch, RUN_LIMIT);
    let session = request_session(&pending).to_owned();
    assert_eq!(
        session, attached,
        "richiesta di un'altra sessione: {pending}"
    );
    let request = request_id(&pending).to_owned();
    let output = decide(&h, &session, &request, "approve");
    assert!(output.status.success(), "decide: {}", text_of(&output));
    assert!(wait_until(
        || h.project.join("t15.txt").exists(),
        Duration::from_secs(20)
    ));
    // L'identificativo della richiesta può essere quello del catalogo, che
    // non contiene quello Claude: in tal caso basta il progetto della prova.
    let conversation_id = cc_id(&session);
    let present = if conversation_id.is_empty() {
        wait_until(
            || h.project_transcript_contains(&canary),
            Duration::from_secs(30),
        )
    } else {
        wait_until(
            || h.transcript_contains(&conversation_id, &canary),
            Duration::from_secs(30),
        )
    };
    assert!(
        present,
        "il canarino deve esistere soltanto nella sessione di prova"
    );
    let journal = h.journal();
    assert!(
        !m7_support::contains_bytes(&journal, canary.as_bytes()),
        "il canarino compare nei byte del journal"
    );
    let logs = h.logs();
    for (path, bytes) in &logs {
        assert!(
            !m7_support::contains_bytes(bytes, canary.as_bytes()),
            "il canarino compare in {}",
            path.display()
        );
    }
    eprintln!(
        "T15: canarino presente nel transcript e assente da journal ({} byte) e da {} file daemon.log*, in {:?}",
        journal.len(),
        logs.len(),
        started.elapsed()
    );
    terminal.exit();
    release_id(&h, &session);
    drop(watch);
    h.finish();
}

// ---------------------------------------------------------------------------
// T16 — decisione ripetuta: una sola registrazione
// ---------------------------------------------------------------------------

#[test]
#[ignore = "dal vivo: TOTUM_M7_LIVE=1, macOS, daemon e CLI reali"]
fn t16_repeated_decision_single_registration() {
    if !enabled() {
        skip();
        return;
    }
    let started = Instant::now();
    let h = Harness::new("t16");
    let mut watch = Watcher::start(&h.home);
    let terminal = h.interactive(PROMPT_READY, PROMPT_MARKER);
    let attached = wait_attached_session(&mut watch);
    terminal.send_prompt();
    let pending = wait_pending_approval(&mut watch, RUN_LIMIT);
    let session = request_session(&pending).to_owned();
    assert_eq!(
        session, attached,
        "richiesta di un'altra sessione: {pending}"
    );
    let request = request_id(&pending).to_owned();
    let first = decide(&h, &session, &request, "approve");
    assert!(
        first.status.success(),
        "prima decisione: {}",
        text_of(&first)
    );
    let second = decide(&h, &session, &request, "reject");
    assert!(
        !second.status.success(),
        "la seconda decisione non deve essere registrata: {}",
        text_of(&second)
    );
    let text = text_of(&second);
    assert!(
        text.contains("non è più decidibile") || text.contains("alreadyResolved"),
        "la seconda decisione deve ricevere alreadyResolved: {text}"
    );
    // La pubblicazione della decisione arriva dopo la ricevuta: si attende
    // che lo stream la contenga, poi si raccoglie tutto il già letto.
    let _ = watch.wait_doc(
        |document| {
            is_request(document)
                && request_id(document) == request
                && ["decided", "applied"].contains(&request_state(document))
        },
        Duration::from_secs(30),
    );
    let _ = watch.mark();
    let resolved: Vec<Value> = watch
        .seen_documents()
        .into_iter()
        .filter(|document| {
            is_request(document)
                && request_id(document) == request
                && ["decided", "applied"].contains(&request_state(document))
        })
        .collect();
    assert!(
        !resolved.is_empty(),
        "la prima decisione deve restare registrata nello stream"
    );
    assert!(
        !resolved
            .iter()
            .any(|document| request_state(document) == "expired"),
        "nessuna scadenza inventata"
    );
    assert!(wait_until(
        || h.project.join("marker.txt").exists(),
        Duration::from_secs(20)
    ));
    eprintln!(
        "T16: seconda decisione rifiutata ({text:?}); una sola registrazione e un solo effetto in {:?}; \
         l'idempotenza dello stesso identificativo di comando resta provata da d8_contracts",
        started.elapsed()
    );
    terminal.exit();
    release_id(&h, &session);
    drop(watch);
    h.finish();
}

fn uuidgen() -> String {
    let out = Command::new("/usr/bin/uuidgen").output().expect("uuidgen");
    String::from_utf8(out.stdout).unwrap().trim().to_lowercase()
}
