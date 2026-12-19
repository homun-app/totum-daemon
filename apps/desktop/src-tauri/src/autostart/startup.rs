//! Che cosa l'avvio dell'applicazione fa del daemon (DA7d, DA7e).
//!
//! DA7d: «Restart to update» ferma il daemon prima dell'installazione e
//! scrive il segnaposto; all'avvio il daemon torna acceso se lo era, con
//! l'avvio di DA2.
//!
//! DA7e, su macOS in pacchetto, due cose in più. Il **Launch Agent** di DA5,
//! se c'è ancora, diventa l'agente di `SMAppService`: il daemon che risponde è
//! fermato in modo ordinato, l'agente è registrato — e launchd lo riavvia —,
//! il Launch Agent è tolto; se la registrazione non riesce il Launch Agent
//! resta. Dopo un **aggiornamento**, con l'agente registrato, l'agente si
//! registra di nuovo — «If an app updates either the plist or the executable
//! for a LaunchAgent or LaunchDaemon, the SMAppService must be re-registered
//! or it may not launch» —, deregistrato prima.
//!
//! In entrambi i casi il daemon è poi portato allo stato in cui deve restare:
//! acceso se il segnaposto lo dice o, senza aggiornamento, se rispondeva;
//! spento altrimenti. Una migrazione non accende un daemon che l'utente aveva
//! spento. Registrare l'agente non avvia il daemon in modo sincrono: launchd
//! lo fa partire subito, ma per conto suo, così chi deve lasciarlo spento lo
//! attende prima di fermarlo in modo ordinato e chi deve lasciarlo acceso lo
//! attende prima di avviarlo con DA2 — altrimenti due istanze si contendono il
//! lock della radice. Se una registrazione fallisce dopo aver fermato il
//! daemon, questo torna acceso com'era.
//!
//! [`plan`] decide da ciò che l'avvio trova ([`Found`]) ed è pura; [`run`]
//! esegue il piano sulle [`Actions`], che in produzione sono il monitor e il
//! servizio ([`Live`]) e nelle prove un registratore.

use std::time::Duration;

use totum_daemon::autostart::Status;

use super::agent::Launched;
use super::{DaemonControl, Error, LAUNCH_TIMEOUT, ProcessDaemon, agent, bundle};
use crate::daemon::error::DaemonError;

/// Ciò che l'avvio trova, letto prima di fare qualsiasi cosa.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    /// Un segnaposto di DA7d è stato consumato: il pacchetto è cambiato, o
    /// doveva.
    pub updated: bool,
    /// Il daemon era acceso prima dell'installazione.
    pub restart_daemon: bool,
    /// Su macOS, in pacchetto: il daemon ha l'agente di `SMAppService`.
    pub agent: bool,
    /// L'agente è registrato.
    pub registered: bool,
    /// Il Launch Agent di DA5, di Totum, c'è ancora.
    pub legacy: bool,
    /// Il daemon risponde ora.
    pub running: bool,
}

impl Found {
    /// Lo stato in cui il daemon deve restare: dopo un aggiornamento quello
    /// che dice il segnaposto, altrimenti quello che ha trovato l'avvio.
    pub fn target(&self) -> bool {
        if self.updated {
            self.restart_daemon
        } else {
            self.running
        }
    }
}

/// Un passo del piano, nell'ordine in cui avviene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Fermare il daemon che risponde, registrare l'agente — che lo riavvia
    /// — e togliere il Launch Agent di DA5.
    Migrate,
    /// Deregistrare l'agente e registrarlo di nuovo: l'eseguibile del
    /// pacchetto è cambiato.
    Reregister,
    /// Portare il daemon allo stato in cui deve restare.
    Settle,
    /// Avviare il daemon con l'avvio di DA2.
    Start,
}

/// Che cosa l'avvio fa, da ciò che trova.
///
/// Dopo un aggiornamento un agente registrato si registra di nuovo, a meno
/// che la migrazione non lo registri per prima: quella registrazione è già
/// nuova. Dopo una registrazione il daemon è riconciliato ([`Step::Settle`]),
/// perché registrarlo lo fa partire; senza registrazioni da fare, va avviato
/// se deve esserlo e non lo è — l'avvio di DA7d — e per il resto lo stato
/// trovato è quello che l'utente ha scelto.
pub fn plan(found: &Found) -> Vec<Step> {
    let registration = match found {
        Found { agent: false, .. } => None,
        Found { legacy: true, .. } => Some(Step::Migrate),
        Found {
            updated: true,
            registered: true,
            ..
        } => Some(Step::Reregister),
        Found { .. } => None,
    };
    match registration {
        Some(step) => vec![step, Step::Settle],
        None if found.target() && !found.running => vec![Step::Start],
        None => Vec::new(),
    }
}

/// Ciò che il piano fa accadere: in produzione il monitor e il servizio, nelle
/// prove un registratore.
pub trait Actions: DaemonControl {
    /// Registra l'agente: se non lo era, launchd avvia il daemon.
    fn register_agent(&mut self) -> Result<Launched, Error>;
    /// Deregistra l'agente: un'istanza in corso è terminata dal sistema.
    fn unregister_agent(&mut self) -> Result<(), Error>;
    /// Toglie il Launch Agent di DA5.
    fn remove_legacy(&mut self) -> Result<(), Error>;
}

/// Esegue il piano. Le azioni che non riescono sono dette a `note`; una
/// registrazione che non riesce abbandona il resto del piano — il Launch
/// Agent resta —, e il daemon è comunque portato allo stato in cui deve
/// restare: riacceso con DA2 se era acceso, fermo se doveva restare tale.
pub fn run(found: &Found, actions: &mut dyn Actions, note: &mut dyn FnMut(&str)) {
    let steps = plan(found);
    if steps.is_empty() {
        return;
    }
    let target = found.target();
    note(&format!(
        "piano: {}, daemon {}",
        steps
            .iter()
            .map(|step| format!("{step:?}"))
            .collect::<Vec<_>>()
            .join(", "),
        if target { "acceso" } else { "fermo" }
    ));
    let mut launching = Launched::No;
    for step in &steps {
        match step {
            Step::Migrate => match migrate(found, actions, note) {
                Some(launched) => launching = launched,
                None => break,
            },
            Step::Reregister => match reregister(actions, note) {
                Some(launched) => launching = launched,
                None => break,
            },
            Step::Start => {
                if let Err(error) = actions.start() {
                    note(&format!(
                        "il daemon non è ripartito con l'avvio di DA2: {error}"
                    ));
                }
            }
            Step::Settle => break,
        }
    }
    // L'avvio di DA7d non si ripete: un piano senza registrazioni ha fatto
    // quello che aveva da fare.
    if steps.first() != Some(&Step::Start) {
        settle(target, launching == Launched::Yes, actions, note);
    }
}

/// `Some` se il piano continua — con l'esito della registrazione —, `None` se
/// è da abbandonare: il Launch Agent resta com'era.
fn migrate(
    found: &Found,
    actions: &mut dyn Actions,
    note: &mut dyn FnMut(&str),
) -> Option<Launched> {
    // Il job vecchio resta caricato nella sessione corrente ma, senza
    // `KeepAlive`, non riparte: dal prossimo accesso c'è il solo agente.
    if found.running
        && let Err(error) = actions.stop()
    {
        note(&format!(
            "il daemon non si è fermato per la migrazione: il Launch Agent resta: {error}"
        ));
        return None;
    }
    let launched = match actions.register_agent() {
        Ok(launched) => {
            note(match launched {
                Launched::Yes => "l'agente è registrato: launchd avvia il daemon dal pacchetto",
                Launched::No => "l'agente era già registrato: nulla è partito adesso",
            });
            launched
        }
        Err(error) => {
            note(&format!(
                "l'agente non si è registrato: il Launch Agent resta: {error}"
            ));
            return None;
        }
    };
    // Registrato: l'agente c'è, e lo stato dell'interruttore conta il Launch
    // Agent come da riparare finché resta.
    if let Err(error) = actions.remove_legacy() {
        note(&format!(
            "il Launch Agent di DA5 non si è tolto: «Repair» lo rifà: {error}"
        ));
    }
    Some(launched)
}

/// `Some` se il piano continua — con l'esito della registrazione —, `None` se
/// è da abbandonare: l'agente non si è registrato di nuovo.
fn reregister(actions: &mut dyn Actions, note: &mut dyn FnMut(&str)) -> Option<Launched> {
    if let Err(error) = actions.unregister_agent() {
        note(&format!(
            "l'agente non si è deregistrato: si registra di nuovo lo stesso: {error}"
        ));
    }
    match actions.register_agent() {
        Ok(launched) => {
            note(match launched {
                Launched::Yes => {
                    "l'agente è registrato di nuovo: launchd avvia il daemon dal pacchetto"
                }
                Launched::No => "l'agente era già registrato: nulla è partito adesso",
            });
            Some(launched)
        }
        Err(error) => {
            note(&format!("l'agente non si è registrato di nuovo: {error}"));
            None
        }
    }
}

/// Porta il daemon allo stato in cui deve restare. `launching` dice che una
/// registrazione ne ha fatto partire uno: launchd lo avvia per conto suo e in
/// un momento suo, così lo si attende — se deve restare spento, prima di
/// fermarlo in modo ordinato; se deve restare acceso, prima di avviarlo con
/// DA2, che altrimenti si contenderebbe il lock della radice con l'istanza di
/// launchd. Se non arriva entro la scadenza, lo si dice.
fn settle(running: bool, launching: bool, actions: &mut dyn Actions, note: &mut dyn FnMut(&str)) {
    if launching && !actions.await_occupied(LAUNCH_TIMEOUT) {
        note(&format!(
            "il daemon non è partito con l'agente entro {} s",
            LAUNCH_TIMEOUT.as_secs()
        ));
    }
    let outcome = if running {
        if actions.occupied() {
            return;
        }
        note("il daemon torna acceso con l'avvio di DA2");
        actions.start()
    } else if actions.occupied() {
        note("il daemon resta fermo, com'era: lo si ferma in modo ordinato");
        actions.stop()
    } else {
        return;
    };
    if let Err(error) = outcome {
        note(&format!("lo stato del daemon non è ripristinato: {error}"));
    }
}

/// Ciò che l'avvio trova ora: dal segnaposto di DA7d e dal sistema, in sola
/// lettura e senza lock. Dove non c'è l'agente — fuori da un pacchetto di
/// macOS — e non c'è stato un aggiornamento non si chiede nulla al sistema:
/// il piano è vuoto.
pub fn found(updated: bool, restart_daemon: bool) -> Found {
    let bundled = cfg!(target_os = "macos")
        && std::env::current_exe().is_ok_and(|executable| bundle::in_bundle(&executable));
    // Solo una registrazione di Totum che funziona migra: un oggetto estraneo
    // o incompleto non si tocca, e non è nemmeno un avvio all'accesso.
    let legacy = bundled
        && matches!(
            totum_daemon::autostart::status(),
            Ok(Status::Registered { .. })
        );
    let registered = bundled && matches!(agent::agent_status(), Ok(super::Part::Registered { .. }));
    let running = (bundled || updated) && daemon_present();
    Found {
        updated,
        restart_daemon,
        agent: bundled,
        registered,
        legacy,
        running,
    }
}

/// Se il daemon risponde, o tiene ancora l'endpoint.
fn daemon_present() -> bool {
    !matches!(crate::daemon::presence(), crate::daemon::Presence::Absent)
}

/// Le azioni del processo: il monitor del daemon e il servizio di accesso.
pub(crate) struct Live<'a> {
    pub daemon: ProcessDaemon<'a>,
}

impl DaemonControl for Live<'_> {
    fn occupied(&self) -> bool {
        self.daemon.occupied()
    }

    fn stop(&mut self) -> Result<(), DaemonError> {
        self.daemon.stop()
    }

    fn start(&mut self) -> Result<(), DaemonError> {
        self.daemon.start()
    }

    fn await_occupied(&mut self, timeout: Duration) -> bool {
        self.daemon.await_occupied(timeout)
    }
}

impl Actions for Live<'_> {
    fn register_agent(&mut self) -> Result<Launched, Error> {
        agent::register_current()
    }

    fn unregister_agent(&mut self) -> Result<(), Error> {
        agent::unregister_current()
    }

    fn remove_legacy(&mut self) -> Result<(), Error> {
        totum_daemon::autostart::remove()
            .map(|_| ())
            .map_err(|failure| Error::Daemon(*failure.error))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::time::Duration;

    use super::{Actions, Found, Launched, Step, plan, run};
    use crate::autostart::{DaemonControl, Error, LAUNCH_TIMEOUT};
    use crate::daemon::DaemonError;

    /// Un'esecuzione con tutte le letture note: in pacchetto, agente
    /// registrato, daemon acceso, senza aggiornamento né Launch Agent.
    fn found() -> Found {
        Found {
            updated: false,
            restart_daemon: false,
            agent: true,
            registered: true,
            legacy: false,
            running: true,
        }
    }

    /// Un account che ha il solo Launch Agent di DA5: l'agente non c'è.
    fn migrating() -> Found {
        Found {
            legacy: true,
            registered: false,
            ..found()
        }
    }

    #[test]
    fn the_daemon_keeps_the_state_the_placeholder_decides_after_an_update_and_the_one_found_otherwise()
     {
        let mut input = found();
        assert!(input.target());
        input.running = false;
        assert!(!input.target());
        // Dopo un aggiornamento conta il segnaposto, non ciò che si trova.
        input.updated = true;
        input.restart_daemon = true;
        assert!(input.target());
        input.restart_daemon = false;
        assert!(!input.target());
    }

    #[test]
    fn the_plan_follows_what_the_startup_finds() {
        let cases = vec![
            // In pacchetto, senza aggiornamento e senza Launch Agent: nulla,
            // anche se il daemon è fermo — è lo stato che l'utente ha scelto.
            (found(), vec![]),
            (
                Found {
                    running: false,
                    ..found()
                },
                vec![],
            ),
            // Il Launch Agent di DA5 diventa l'agente: il daemon che risponde
            // resta acceso, quello fermo resta fermo.
            (migrating(), vec![Step::Migrate, Step::Settle]),
            (
                Found {
                    running: false,
                    ..migrating()
                },
                vec![Step::Migrate, Step::Settle],
            ),
            // Dopo un aggiornamento l'agente registrato si registra di nuovo,
            // e il daemon torna come lo dice il segnaposto.
            (
                Found {
                    updated: true,
                    restart_daemon: true,
                    ..found()
                },
                vec![Step::Reregister, Step::Settle],
            ),
            (
                Found {
                    updated: true,
                    restart_daemon: false,
                    ..found()
                },
                vec![Step::Reregister, Step::Settle],
            ),
            // Dopo un aggiornamento con il Launch Agent: la migrazione
            // registra l'agente per prima, e quella è già la registrazione
            // nuova; non si registra di nuovo.
            (
                Found {
                    updated: true,
                    restart_daemon: true,
                    running: false,
                    ..migrating()
                },
                vec![Step::Migrate, Step::Settle],
            ),
            // Dopo un aggiornamento senza agente registrato — o spento in
            // Impostazioni di Sistema — non si tocca nulla: il segnaposto
            // decide un avvio normale.
            (
                Found {
                    updated: true,
                    restart_daemon: true,
                    registered: false,
                    running: false,
                    ..found()
                },
                vec![Step::Start],
            ),
            (
                Found {
                    updated: true,
                    restart_daemon: false,
                    registered: false,
                    running: false,
                    ..found()
                },
                vec![],
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(plan(&input), expected, "{input:?}");
        }
    }

    #[test]
    fn elsewhere_and_outside_a_bundle_the_placeholder_decides_as_in_da7d() {
        let base = Found {
            agent: false,
            legacy: false,
            registered: false,
            ..found()
        };
        // Nessun segnaposto: nulla, anche col daemon fermo.
        assert_eq!(
            plan(&Found {
                running: false,
                ..base
            }),
            []
        );
        // Il segnaposto riporta acceso il daemon se lo era e non lo è già.
        assert_eq!(
            plan(&Found {
                updated: true,
                restart_daemon: true,
                running: false,
                ..base
            }),
            [Step::Start]
        );
        assert_eq!(
            plan(&Found {
                updated: true,
                restart_daemon: true,
                ..base
            }),
            []
        );
        assert_eq!(
            plan(&Found {
                updated: true,
                restart_daemon: false,
                running: false,
                ..base
            }),
            []
        );
        // Su macOS fuori da un pacchetto il Launch Agent è il meccanismo di
        // DA5: non si migra.
        assert_eq!(
            plan(&Found {
                updated: true,
                restart_daemon: true,
                running: false,
                legacy: true,
                ..base
            }),
            [Step::Start]
        );
    }

    /// La scadenza dell'attesa è quella dell'avvio di DA2.
    #[test]
    fn the_launch_is_awaited_as_long_as_a_start_waits_for_readiness() {
        assert_eq!(LAUNCH_TIMEOUT, crate::daemon::START_TIMEOUT);
        assert_eq!(LAUNCH_TIMEOUT, Duration::from_secs(15));
    }

    /// Le azioni come le registra una prova: la sequenza, con gli esiti decisi
    /// dalla prova. `occupied` segue ciò che le azioni fanno — lo stop e la
    /// deregistrazione tolgono il daemon, l'avvio e la registrazione lo
    /// mettono — salvo gli esiti che la prova fa fallire. launchd non è
    /// sincrono: dopo una registrazione nuova il daemon risponde soltanto
    /// dopo `launch_in` sondaggi di `await_occupied`, o mai se è `None`.
    #[derive(Default)]
    struct Recorder {
        calls: Vec<String>,
        occupied: bool,
        registered: bool,
        launch_in: Option<u32>,
        polls: Vec<u32>,
        pending: Option<u32>,
        stop_fails: bool,
        start_fails: bool,
        register_fails: bool,
        unregister_fails: bool,
        legacy_fails: bool,
    }

    impl DaemonControl for Recorder {
        fn occupied(&self) -> bool {
            self.occupied
        }

        fn stop(&mut self) -> Result<(), DaemonError> {
            self.calls.push("stop".to_owned());
            if self.stop_fails {
                return Err(DaemonError::StillRunning {
                    timeout: Duration::from_secs(15),
                });
            }
            self.occupied = false;
            self.pending = None;
            Ok(())
        }

        fn start(&mut self) -> Result<(), DaemonError> {
            self.calls.push("start".to_owned());
            if self.start_fails {
                return Err(DaemonError::internal("il binario manca"));
            }
            self.occupied = true;
            Ok(())
        }

        fn await_occupied(&mut self, _timeout: Duration) -> bool {
            self.calls.push("await".to_owned());
            let mut polls = 0;
            while let Some(left) = self.pending {
                polls += 1;
                if left == 0 {
                    self.pending = None;
                    self.occupied = true;
                } else {
                    self.pending = Some(left - 1);
                }
            }
            self.polls.push(polls);
            self.occupied
        }
    }

    impl Actions for Recorder {
        fn register_agent(&mut self) -> Result<Launched, Error> {
            self.calls.push("register".to_owned());
            if self.register_fails {
                return Err(Error::AgentSignature);
            }
            if self.registered {
                return Ok(Launched::No);
            }
            self.registered = true;
            self.pending = self.launch_in;
            Ok(Launched::Yes)
        }

        fn unregister_agent(&mut self) -> Result<(), Error> {
            self.calls.push("unregister".to_owned());
            if self.unregister_fails {
                return Err(Error::Detail("servizio non disponibile".to_owned()));
            }
            // Ciò che l'agente avviava, il sistema lo termina.
            self.registered = false;
            self.occupied = false;
            self.pending = None;
            Ok(())
        }

        fn remove_legacy(&mut self) -> Result<(), Error> {
            self.calls.push("removeLegacy".to_owned());
            if self.legacy_fails {
                return Err(Error::Detail("non si toglie".to_owned()));
            }
            Ok(())
        }
    }

    /// Il registratore com'è l'esecuzione che ha trovato `input`: l'agente è
    /// registrato se l'avvio lo ha letto tale, e launchd parte subito.
    fn started(input: &Found) -> Recorder {
        Recorder {
            occupied: input.running,
            registered: input.registered,
            launch_in: Some(0),
            ..Recorder::default()
        }
    }

    /// Esegue il piano sul registratore: le azioni in ordine — un'attesa di
    /// più di un sondaggio dice quanti — e ciò che l'esecuzione ha detto.
    fn execute(input: &Found, recorder: &mut Recorder) -> (Vec<String>, Vec<String>) {
        let notes = RefCell::new(Vec::new());
        run(input, recorder, &mut |line| {
            notes.borrow_mut().push(line.to_owned())
        });
        let mut waits = 0;
        let calls = std::mem::take(&mut recorder.calls)
            .into_iter()
            .map(|call| {
                if call != "await" {
                    return call;
                }
                let polls = recorder.polls[waits];
                waits += 1;
                if polls > 1 {
                    format!("await×{polls}")
                } else {
                    call
                }
            })
            .collect();
        (calls, notes.into_inner())
    }

    #[test]
    fn the_migration_stops_registers_and_removes_in_order() {
        // Il daemon risponde: è fermato, riavviato da launchd — e l'avvio lo
        // attende, senza avviarlo una seconda volta —, e il Launch Agent se ne
        // va.
        let input = migrating();
        let mut recorder = started(&input);
        let (calls, notes) = execute(&input, &mut recorder);
        assert_eq!(calls, ["stop", "register", "removeLegacy", "await"]);
        assert_eq!(
            notes,
            [
                "piano: Migrate, Settle, daemon acceso",
                "l'agente è registrato: launchd avvia il daemon dal pacchetto",
            ]
        );
        assert!(recorder.occupied);

        // Fermo: registrato — e launchd lo fa partire —, poi fermato di nuovo:
        // lo stato dell'utente è conservato.
        let input = Found {
            running: false,
            ..migrating()
        };
        let mut recorder = started(&input);
        let (calls, notes) = execute(&input, &mut recorder);
        assert_eq!(calls, ["register", "removeLegacy", "await", "stop"]);
        assert_eq!(notes[0], "piano: Migrate, Settle, daemon fermo");
        assert_eq!(notes.len(), 3, "{notes:?}");
        assert_eq!(
            notes[2],
            "il daemon resta fermo, com'era: lo si ferma in modo ordinato"
        );
        assert!(!recorder.occupied);

        // Un Launch Agent che non si toglie non abbandona: l'agente c'è, e lo
        // stato resta da riparare.
        let input = migrating();
        let mut recorder = Recorder {
            legacy_fails: true,
            ..started(&input)
        };
        let (calls, notes) = execute(&input, &mut recorder);
        assert_eq!(calls, ["stop", "register", "removeLegacy", "await"]);
        assert_eq!(notes.len(), 3, "{notes:?}");
        assert!(
            notes[2].contains("Repair") && notes[2].contains("non si toglie"),
            "{notes:?}"
        );
        assert!(recorder.occupied);

        // L'agente era già registrato — la rimozione del Launch Agent era
        // fallita —: fermato per la consegna, non riparte da solo, e torna
        // acceso con l'avvio di DA2.
        let input = Found {
            legacy: true,
            ..found()
        };
        let mut recorder = started(&input);
        let (calls, notes) = execute(&input, &mut recorder);
        assert_eq!(calls, ["stop", "register", "removeLegacy", "start"]);
        assert_eq!(
            notes[1],
            "l'agente era già registrato: nulla è partito adesso"
        );
        assert!(recorder.occupied);
    }

    #[test]
    fn a_slow_launch_is_awaited_before_the_daemon_is_stopped_or_started() {
        // Deve restare spento: launchd impiega tre sondaggi, e lo si attende
        // prima di fermarlo — fermarlo subito non farebbe nulla, e il daemon
        // resterebbe acceso.
        let input = Found {
            running: false,
            ..migrating()
        };
        let mut recorder = Recorder {
            launch_in: Some(3),
            ..started(&input)
        };
        let (calls, _) = execute(&input, &mut recorder);
        assert_eq!(calls, ["register", "removeLegacy", "await×4", "stop"]);
        assert!(!recorder.occupied);

        // Deve restare acceso: lo si attende, e non si avvia due volte.
        let input = Found {
            updated: true,
            restart_daemon: true,
            running: false,
            ..found()
        };
        let mut recorder = Recorder {
            launch_in: Some(2),
            ..started(&input)
        };
        let (calls, _) = execute(&input, &mut recorder);
        assert_eq!(calls, ["unregister", "register", "await×3"]);
        assert!(recorder.occupied);
    }

    #[test]
    fn a_launch_that_never_comes_is_waited_for_then_replaced_or_forgotten() {
        // Doveva restare acceso: l'avvio di DA2 prende il posto di launchd.
        let input = Found {
            updated: true,
            restart_daemon: true,
            running: false,
            ..found()
        };
        let mut recorder = Recorder {
            launch_in: None,
            ..started(&input)
        };
        let (calls, notes) = execute(&input, &mut recorder);
        assert_eq!(calls, ["unregister", "register", "await", "start"]);
        assert_eq!(notes[2], "il daemon non è partito con l'agente entro 15 s");
        assert_eq!(notes[3], "il daemon torna acceso con l'avvio di DA2");
        assert!(recorder.occupied);

        // Doveva restare spento: non c'è nulla da fermare, e lo si dice.
        let input = Found {
            updated: true,
            running: false,
            ..found()
        };
        let mut recorder = Recorder {
            launch_in: None,
            ..started(&input)
        };
        let (calls, notes) = execute(&input, &mut recorder);
        assert_eq!(calls, ["unregister", "register", "await"]);
        assert_eq!(notes.len(), 3, "{notes:?}");
        assert!(!recorder.occupied);
    }

    #[test]
    fn a_migration_that_cannot_register_leaves_the_launch_agent_and_reconciles_the_daemon() {
        // Il daemon non si ferma: non si registra nulla, e il Launch Agent
        // resta.
        let input = migrating();
        let mut recorder = Recorder {
            stop_fails: true,
            ..started(&input)
        };
        let (calls, notes) = execute(&input, &mut recorder);
        assert_eq!(calls, ["stop"]);
        assert!(notes[1].contains("il Launch Agent resta"), "{notes:?}");
        assert!(recorder.occupied);

        // Fermato per registrare, ma la registrazione è rifiutata: il daemon
        // torna acceso com'era — con l'avvio di DA2 — e il Launch Agent resta.
        let mut recorder = Recorder {
            register_fails: true,
            ..started(&input)
        };
        let (calls, notes) = execute(&input, &mut recorder);
        assert_eq!(calls, ["stop", "register", "start"]);
        assert!(notes[1].contains("il Launch Agent resta"), "{notes:?}");
        assert_eq!(notes[2], "il daemon torna acceso con l'avvio di DA2");
        assert!(recorder.occupied);

        // Dopo un aggiornamento in cui il daemon era spento, fermato per la
        // migrazione perché rispondeva: resta spento, e non si riparte.
        let input = Found {
            updated: true,
            ..migrating()
        };
        let mut recorder = Recorder {
            register_fails: true,
            ..started(&input)
        };
        let (calls, notes) = execute(&input, &mut recorder);
        assert_eq!(calls, ["stop", "register"]);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(!recorder.occupied);

        // Fermo e da riaccendere dopo l'aggiornamento: la registrazione
        // rifiutata lascia il via libera all'avvio di DA2.
        let input = Found {
            updated: true,
            restart_daemon: true,
            running: false,
            ..migrating()
        };
        let mut recorder = Recorder {
            register_fails: true,
            ..started(&input)
        };
        let (calls, _) = execute(&input, &mut recorder);
        assert_eq!(calls, ["register", "start"]);
        assert!(recorder.occupied);
    }

    #[test]
    fn after_an_update_the_agent_is_registered_again_and_the_daemon_follows_the_placeholder() {
        // Era acceso: deregistrato e registrato di nuovo, acceso da launchd.
        let input = Found {
            updated: true,
            restart_daemon: true,
            running: false,
            ..found()
        };
        let mut recorder = started(&input);
        let (calls, notes) = execute(&input, &mut recorder);
        assert_eq!(calls, ["unregister", "register", "await"]);
        assert_eq!(
            notes,
            [
                "piano: Reregister, Settle, daemon acceso",
                "l'agente è registrato di nuovo: launchd avvia il daemon dal pacchetto",
            ]
        );
        assert!(recorder.occupied);

        // Era spento: dopo la ri-registrazione è fermato in modo ordinato.
        let input = Found {
            updated: true,
            running: false,
            ..found()
        };
        let mut recorder = started(&input);
        let (calls, _) = execute(&input, &mut recorder);
        assert_eq!(calls, ["unregister", "register", "await", "stop"]);
        assert!(!recorder.occupied);

        // Deregistrare non riesce e l'agente risulta già registrato: nulla
        // riparte da solo — il daemon è fermo da prima dell'installazione —,
        // e torna acceso con l'avvio di DA2.
        let input = Found {
            updated: true,
            restart_daemon: true,
            running: false,
            ..found()
        };
        let mut recorder = Recorder {
            unregister_fails: true,
            ..started(&input)
        };
        let (calls, notes) = execute(&input, &mut recorder);
        assert_eq!(calls, ["unregister", "register", "start"]);
        assert!(
            notes[1].contains("si registra di nuovo lo stesso"),
            "{notes:?}"
        );
        assert_eq!(
            notes[2],
            "l'agente era già registrato: nulla è partito adesso"
        );
        assert!(recorder.occupied);

        // Registrare di nuovo non riesce: l'aggiornamento è installato ma
        // l'agente potrebbe non avviare più il daemon all'accesso — con la
        // firma ad hoc può accadere —; ora torna acceso con l'avvio di DA2, e
        // l'interruttore mostrerà che cosa ne è dello stato.
        let mut recorder = Recorder {
            register_fails: true,
            ..started(&input)
        };
        let (calls, notes) = execute(&input, &mut recorder);
        assert_eq!(calls, ["unregister", "register", "start"]);
        assert!(
            notes[1].contains("non si è registrato di nuovo"),
            "{notes:?}"
        );
        assert!(recorder.occupied);

        // Doveva restare spento, la deregistrazione riesce e registrare no:
        // non c'è nulla da riconciliare.
        let input = Found {
            updated: true,
            ..found()
        };
        let mut recorder = Recorder {
            register_fails: true,
            ..started(&input)
        };
        let (calls, _) = execute(&input, &mut recorder);
        assert_eq!(calls, ["unregister", "register"]);
        assert!(!recorder.occupied);

        // Doveva restare spento, la deregistrazione non riesce e il daemon
        // risponde ancora: è fermato in modo ordinato.
        let mut recorder = Recorder {
            unregister_fails: true,
            register_fails: true,
            ..started(&input)
        };
        let (calls, _) = execute(&input, &mut recorder);
        assert_eq!(calls, ["unregister", "register", "stop"]);
        assert!(!recorder.occupied);
    }

    #[test]
    fn a_plain_start_and_a_failed_action_are_only_noted() {
        // Nulla da fare: nessuna azione, nessuna nota.
        let mut recorder = started(&found());
        assert_eq!(execute(&found(), &mut recorder), (vec![], vec![]));

        // L'avvio che non riesce lo dice, senza altro: un avvio di DA7d non si
        // ripete.
        let input = Found {
            updated: true,
            restart_daemon: true,
            registered: false,
            running: false,
            ..found()
        };
        let mut recorder = Recorder {
            start_fails: true,
            ..started(&input)
        };
        let (calls, notes) = execute(&input, &mut recorder);
        assert_eq!(calls, ["start"]);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(
            notes[1].contains("non è ripartito") && notes[1].contains("il binario manca"),
            "{notes:?}"
        );
        assert!(!recorder.occupied);

        // Fuori da un pacchetto, come sopra: una volta sola.
        let input = Found {
            agent: false,
            updated: true,
            restart_daemon: true,
            running: false,
            ..found()
        };
        let mut recorder = Recorder {
            start_fails: true,
            ..started(&input)
        };
        let (calls, _) = execute(&input, &mut recorder);
        assert_eq!(calls, ["start"]);

        // L'arresto che non riesce dopo una registrazione lo dice.
        let input = Found {
            updated: true,
            ..found()
        };
        let mut recorder = Recorder {
            stop_fails: true,
            ..started(&input)
        };
        let (calls, notes) = execute(&input, &mut recorder);
        assert_eq!(calls, ["unregister", "register", "await", "stop"]);
        assert!(
            notes[3].contains("lo stato del daemon non è ripristinato"),
            "{notes:?}"
        );
    }
}
