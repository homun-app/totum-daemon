//! Il daemon come agente di `SMAppService` (DA7e), su macOS e in pacchetto.
//!
//! DA5 registrava il daemon con un Launch Agent in `~/Library/LaunchAgents`,
//! scritto dalle primitive della libreria. In un pacchetto `.app` c'è il
//! meccanismo attuale di Apple: il plist `com.homun.totum.daemon.plist` sta in
//! `Contents/Library/LaunchAgents/` — ve lo mette il bundler con
//! `bundle.macOS.files` dell'overlay di DA7a — e `SMAppService.agent` lo
//! registra per account. Totum compare una volta sola in Impostazioni di
//! Sistema › Elementi login, con l'agente accanto all'elemento di accesso
//! dell'applicazione, e l'utente può spegnerlo da lì: quello stato è
//! `requiresApproval`, mostrato come in DA5. Come in DA5 le API esigono un
//! pacchetto: fuori non si tenta nulla.
//!
//! Due comportamenti sono dell'SDK e cambiano rispetto a DA5. Registrare
//! l'agente lo avvia — «the LaunchAgent is immediately bootstrapped» —, e
//! deregistrarlo ne uccide l'istanza. Per questo l'interruttore, in pacchetto,
//! ferma prima il daemon in modo ordinato
//! ([`super::change_with_daemon`], dalla decisione di [`handover`]) e l'avvio
//! lo riporta allo stato di prima ([`super::startup`]). L'avvio non è
//! sincrono: launchd parte subito ma per conto suo, e [`Launched`] dice se una
//! registrazione ha fatto partire il daemon.
//!
//! L'etichetta `com.homun.totum.daemon` è nuova di proposito:
//! `app.homun.totum.daemon` resta del Launch Agent della libreria, così nella
//! sessione della migrazione i due job non si contendono la stessa etichetta.
//! La registrazione del daemon in pacchetto è l'agente e, finché resta, il
//! Launch Agent di DA5: questo conta come presente e da riparare, mai come
//! assente, perché avvia davvero il daemon all'accesso.
//!
//! Le parti pure — lo stato dell'SDK verso [`Part`], gli esiti di `register` e
//! `unregister`, che cosa fare al daemon in esecuzione, il plist del
//! repository — sono provate su ogni sistema; le chiamate a `SMAppService`
//! stanno sotto `#[cfg(target_os = "macos")]` e, come in DA5, nessuna prova le
//! fa mai.

#[cfg(any(target_os = "macos", test))]
use std::path::Path;

use super::{Error, Part};

/// Il nome del plist dell'agente, in `Contents/Library/LaunchAgents/` del
/// pacchetto: è quello che `SMAppService.agent(plistName:)` nomina.
pub const PLIST: &str = "com.homun.totum.daemon.plist";

/// Il plist com'è nel repository (`src-tauri/macos/`): le prove lo leggono
/// così com'è, e `check-package.mjs` lo confronta con quello che il bundler
/// copia nel pacchetto.
#[cfg(test)]
pub const PLIST_DOCUMENT: &str = include_str!("../../macos/com.homun.totum.daemon.plist");

/// L'etichetta del job dell'agente.
#[cfg(test)]
pub const LABEL: &str = "com.homun.totum.daemon";

#[cfg(any(target_os = "macos", test))]
/// Ciò che l'agente avvia, relativo al pacchetto: vale in `/Applications`
/// come in `~/Applications`, e in qualunque altra cartella l'utente lo metta.
pub const PROGRAM: &str = "Contents/MacOS/totum-daemon";

#[cfg(any(target_os = "macos", test))]
/// Il Launch Agent di DA5, nella cartella `LaunchAgents` dell'account: resta
/// finché la migrazione non lo toglie.
pub const LEGACY_FILE: &str = "app.homun.totum.daemon.plist";

/// Se registrare l'agente ha fatto partire il daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Launched {
    /// L'agente non era registrato e lo è ora: launchd avvia il daemon —
    /// subito, ma per conto suo e in un momento suo.
    Yes,
    /// L'agente era già registrato: nulla è partito adesso.
    No,
}

/// Che cosa fare al daemon in esecuzione prima di cambiare la registrazione
/// dell'agente.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handover {
    /// Non toccarlo: la registrazione non cambia, oppure non ha mano sul
    /// daemon.
    Leave,
    /// Fermarlo in modo ordinato: la registrazione sta per avviare un daemon
    /// nuovo o per terminare quello in corso.
    Stop,
}

/// La decisione, dall'agente, dall'interruttore e dal daemon che risponde.
///
/// La registrazione cambia se l'agente manca e l'interruttore si accende, o
/// se c'è — anche spento in Impostazioni di Sistema — e l'interruttore si
/// spegne; dove non si può avere non si tenta nulla. Cambiando, il daemon che
/// risponde è fermato prima: registrare avvierebbe una seconda istanza, che
/// si contenderebbe il lock della radice con quella in corso, e deregistrare
/// terminerebbe quella in corso senza il suo arresto ordinato.
#[cfg(any(target_os = "macos", test))]
pub fn handover(status: &Part, enabled: bool, occupied: bool) -> Handover {
    let changes = match status {
        Part::Absent => enabled,
        Part::Registered { .. } | Part::RequiresApproval => !enabled,
        Part::Unavailable(_) | Part::Incompatible { .. } | Part::Legacy { .. } => false,
    };
    if changes && occupied {
        Handover::Stop
    } else {
        Handover::Leave
    }
}

#[cfg(any(target_os = "macos", test))]
/// Lo stato di `SMAppService.status`, com'è l'intero dell'SDK
/// (`SMAppServiceStatus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServiceStatus(pub isize);

#[cfg(any(target_os = "macos", test))]
impl ServiceStatus {
    pub const NOT_REGISTERED: Self = Self(0);
    pub const ENABLED: Self = Self(1);
    pub const REQUIRES_APPROVAL: Self = Self(2);
    pub const NOT_FOUND: Self = Self(3);
}

#[cfg(any(target_os = "macos", test))]
/// Un rifiuto del servizio: il codice nel dominio di `SMAppService` —
/// `None` se l'errore è di un altro dominio — e la descrizione con cui il
/// sistema lo spiega all'utente.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceError {
    pub code: Option<u32>,
    pub description: String,
}

// Le parti pure hanno un chiamante soltanto su macOS — le chiamate a
// `SMAppService` — e le prove su ogni sistema: senza l'una né le altre non
// si compilano.
//
// I codici di `SMAppServiceErrorDomain`, dall'intestazione `SMAppService.h`
// dell'SDK. Quella del servizio è un'enumerazione senza nomi in Rust: sono
// scritti qui, e la prova `the_codes_are_those_of_the_sdk` li confronta con
// le costanti della crate su macOS.
#[cfg(any(target_os = "macos", test))]
pub mod code {
    pub const INVALID_SIGNATURE: u32 = 3;
    pub const JOB_NOT_FOUND: u32 = 6;
    pub const JOB_PLIST_NOT_FOUND: u32 = 8;
    pub const LAUNCH_DENIED_BY_USER: u32 = 11;
    pub const ALREADY_REGISTERED: u32 = 12;
}

/// Lo stato dell'agente verso l'interruttore, dall'intero dell'SDK.
///
/// `enabled` è registrato, `notRegistered` assente, `requiresApproval` spento
/// in Impostazioni di Sistema; `notFound` — il plist non è nel pacchetto — è
/// un errore che dice di installare Totum di nuovo, e uno stato che questo
/// sistema conosce e noi no non si inventa.
#[cfg(any(target_os = "macos", test))]
pub fn part(status: ServiceStatus, program: &Path) -> Result<Part, Error> {
    match status {
        ServiceStatus::ENABLED => Ok(Part::Registered {
            program: program.to_path_buf(),
        }),
        ServiceStatus::NOT_REGISTERED => Ok(Part::Absent),
        ServiceStatus::REQUIRES_APPROVAL => Ok(Part::RequiresApproval),
        ServiceStatus::NOT_FOUND => Err(Error::AgentMissing),
        other => Err(Error::Detail(format!(
            "SMAppService.agent: stato {} non riconosciuto",
            other.0
        ))),
    }
}

/// L'esito di `registerAndReturnError` verso l'interruttore. «Già registrato»
/// è un successo — e non ha fatto partire nulla —; «l'utente non ha approvato»
/// e «firma non valida» hanno la loro categoria, «plist non trovato» è il
/// pacchetto senza l'agente; il resto è il servizio che ha rifiutato, con la
/// sua descrizione.
#[cfg(any(target_os = "macos", test))]
pub fn registered(error: Option<ServiceError>) -> Result<Launched, Error> {
    match error {
        None => Ok(Launched::Yes),
        Some(ServiceError {
            code: Some(code::ALREADY_REGISTERED),
            ..
        }) => Ok(Launched::No),
        Some(ServiceError {
            code: Some(code::LAUNCH_DENIED_BY_USER),
            ..
        }) => Err(Error::AgentDenied),
        Some(ServiceError {
            code: Some(code::INVALID_SIGNATURE),
            ..
        }) => Err(Error::AgentSignature),
        Some(ServiceError {
            code: Some(code::JOB_PLIST_NOT_FOUND),
            ..
        }) => Err(Error::AgentMissing),
        Some(ServiceError { description, .. }) => Err(Error::Detail(description)),
    }
}

/// L'esito di `unregisterAndReturnError` verso l'interruttore: «già tolto» è
/// un successo; «l'utente non ha approvato» ha la sua categoria; il resto è
/// la descrizione del servizio.
#[cfg(any(target_os = "macos", test))]
pub fn unregistered(error: Option<ServiceError>) -> Result<(), Error> {
    match error {
        None => Ok(()),
        Some(ServiceError {
            code: Some(code::JOB_NOT_FOUND),
            ..
        }) => Ok(()),
        Some(ServiceError {
            code: Some(code::LAUNCH_DENIED_BY_USER),
            ..
        }) => Err(Error::AgentDenied),
        Some(ServiceError { description, .. }) => Err(Error::Detail(description)),
    }
}

#[cfg(target_os = "macos")]
pub(super) use platform::{Agent, Bundled, agent_status, register_current, unregister_current};

// Dove `SMAppService` non esiste l'agente non c'è: il piano dell'avvio non lo
// chiama mai — la parte del daemon è un'altra registrazione — e se fosse
// chiamato lo dice, senza tentare nulla.
#[cfg(not(target_os = "macos"))]
pub(super) fn agent_status() -> Result<Part, Error> {
    Err(Error::Detail(
        "SMAppService non esiste su questo sistema".to_owned(),
    ))
}

#[cfg(not(target_os = "macos"))]
pub(super) fn register_current() -> Result<Launched, Error> {
    agent_status().map(|_| Launched::No)
}

#[cfg(not(target_os = "macos"))]
pub(super) fn unregister_current() -> Result<(), Error> {
    agent_status().map(|_| ())
}

/// Le chiamate a `SMAppService`, soltanto su macOS.
#[cfg(target_os = "macos")]
mod platform {
    use std::path::{Path, PathBuf};

    use objc2::rc::Retained;
    use objc2_foundation::{NSError, NSString};
    use objc2_service_management::{SMAppService, SMAppServiceErrorDomain};
    use totum_daemon::autostart::{Autostart, Layout, Status};

    use super::super::bundle::{in_bundle, root};
    use super::super::change_with_daemon;
    use super::super::{DaemonControl, Error, Part, Registration, Unavailable, service};
    use super::{
        Handover, LEGACY_FILE, Launched, PLIST, PROGRAM, ServiceError, ServiceStatus, handover,
        part, registered, unregistered,
    };

    /// L'agente del daemon nel pacchetto in esecuzione.
    pub(in crate::autostart) struct Agent {
        /// L'eseguibile dell'applicazione: dice se sta in un pacchetto.
        executable: PathBuf,
        /// `Contents/MacOS/totum-daemon` del pacchetto: ciò che l'agente
        /// avvia.
        program: PathBuf,
    }

    impl Agent {
        /// L'agente del pacchetto che contiene l'eseguibile dato.
        pub(in crate::autostart) fn new(executable: &Path) -> Self {
            let program = root(executable)
                .map_or_else(|| executable.to_path_buf(), |bundle| bundle.join(PROGRAM));
            Self {
                executable: executable.to_path_buf(),
                program,
            }
        }

        /// L'agente del pacchetto in esecuzione.
        pub(in crate::autostart) fn current() -> Result<Self, Error> {
            Ok(Self::new(&std::env::current_exe().map_err(Error::Current)?))
        }

        /// Il servizio dell'agente, oppure perché qui non si può chiedere.
        ///
        /// L'ordine è quello di DA5: prima il pacchetto, poi il sistema.
        /// Fuori da un pacchetto `.app` nessuna chiamata a `SMAppService`
        /// avviene.
        fn service(&self) -> Option<Retained<SMAppService>> {
            if !in_bundle(&self.executable) || !service::available() {
                return None;
            }
            // SAFETY: il metodo prende una stringa che vive fino alla fine
            // dell'espressione e restituisce un oggetto nuovo.
            Some(unsafe { SMAppService::agentServiceWithPlistName(&NSString::from_str(PLIST)) })
        }

        /// Lo stato dell'agente.
        pub(in crate::autostart) fn status(&self) -> Result<Part, Error> {
            let Some(service) = self.service() else {
                return Ok(if in_bundle(&self.executable) {
                    Part::Unavailable(Unavailable::UnsupportedSystem)
                } else {
                    Part::Unavailable(Unavailable::NotInBundle)
                });
            };
            // SAFETY: `status` non prende argomenti e restituisce un intero.
            let status = unsafe { service.status() };
            part(ServiceStatus(status.0), &self.program)
        }

        /// Registra l'agente: se non lo era, launchd avvia il daemon.
        pub(in crate::autostart) fn register(&self) -> Result<Launched, Error> {
            let Some(service) = self.service() else {
                return Err(Error::Detail(
                    "SMAppService.agent: fuori da un pacchetto non si registra".to_owned(),
                ));
            };
            // SAFETY: `status` non prende argomenti e restituisce un intero;
            // `registerAndReturnError` non prende argomenti, e l'eventuale
            // errore è un oggetto nuovo, di cui sono letti dominio, codice e
            // testo.
            unsafe {
                let was_absent =
                    part(ServiceStatus(service.status().0), &self.program)? == Part::Absent;
                registered(
                    service
                        .registerAndReturnError()
                        .err()
                        .as_deref()
                        .map(refusal),
                )?;
                Ok(if was_absent {
                    Launched::Yes
                } else {
                    Launched::No
                })
            }
        }

        /// Deregistra l'agente: un'istanza in corso viene terminata dal
        /// sistema — per questo l'interruttore ferma prima il daemon.
        pub(in crate::autostart) fn unregister(&self) -> Result<(), Error> {
            let Some(service) = self.service() else {
                return Err(Error::Detail(
                    "SMAppService.agent: fuori da un pacchetto non si deregistra".to_owned(),
                ));
            };
            // SAFETY: come `registerAndReturnError`.
            unregistered(
                unsafe { service.unregisterAndReturnError() }
                    .err()
                    .as_deref()
                    .map(refusal),
            )
        }
    }

    /// Il rifiuto del servizio, come lo riporta `NSError`.
    fn refusal(error: &NSError) -> ServiceError {
        // I codici contano nel dominio del servizio: un errore di un altro
        // dominio si legge dalla descrizione.
        let domain: &NSString = &error.domain();
        // SAFETY: è una stringa costante del framework, letta soltanto.
        let service_domain = unsafe { SMAppServiceErrorDomain };
        ServiceError {
            code: (domain == service_domain)
                .then(|| u32::try_from(error.code()).unwrap_or(u32::MAX)),
            description: error.localizedDescription().to_string(),
        }
    }

    /// Lo stato dell'agente del pacchetto in esecuzione.
    pub(in crate::autostart) fn agent_status() -> Result<Part, Error> {
        Agent::current()?.status()
    }

    /// Registra l'agente del pacchetto in esecuzione.
    pub(in crate::autostart) fn register_current() -> Result<Launched, Error> {
        Agent::current()?.register()
    }

    /// Deregistra l'agente del pacchetto in esecuzione.
    pub(in crate::autostart) fn unregister_current() -> Result<(), Error> {
        Agent::current()?.unregister()
    }

    /// La registrazione del daemon in pacchetto: l'agente di `SMAppService`
    /// e, finché resta, il Launch Agent di DA5.
    ///
    /// Lo stato è dell'agente; se il Launch Agent di Totum c'è ancora, è
    /// [`Part::Legacy`]: la migrazione ([`super::super::startup`]) non è
    /// riuscita o non è ancora passata, e «Repair» la rifà. Accendere registra
    /// l'agente — che avvia il daemon — e poi toglie il Launch Agent;
    /// spegnere deregistra e toglie.
    pub(in crate::autostart) struct Bundled {
        agent: Agent,
        legacy: Autostart,
        /// La cartella del Launch Agent, per la diagnosi.
        directory: PathBuf,
    }

    impl Bundled {
        /// L'agente del pacchetto dato, sulle primitive del Launch Agent.
        pub(in crate::autostart) fn new(layout: Layout, agent: Agent) -> Self {
            Self {
                agent,
                directory: layout.directory().to_path_buf(),
                legacy: Autostart::new(layout),
            }
        }

        /// Se il Launch Agent di DA5 è una registrazione di Totum che
        /// funziona. Un oggetto estraneo o una registrazione incompleta non si
        /// tocca e non conta.
        fn legacy_present(&self) -> Result<bool, Error> {
            Ok(matches!(
                self.legacy.status().map_err(Error::Daemon)?,
                Status::Registered { .. }
            ))
        }

        fn remove_legacy(&self) -> Result<(), Error> {
            self.legacy
                .remove()
                .map(|_| ())
                .map_err(|failure| Error::Daemon(*failure.error))
        }

        /// Registra l'agente se manca. Se c'è — anche se l'utente non l'ha
        /// approvato — non si tenta: registrarlo di nuovo non cambierebbe la
        /// sua scelta.
        fn register(&self) -> Result<(), Error> {
            match self.agent.status()? {
                Part::Absent => self.agent.register().map(|_| ()),
                Part::Registered { .. }
                | Part::RequiresApproval
                | Part::Unavailable(_)
                | Part::Incompatible { .. }
                | Part::Legacy { .. } => Ok(()),
            }
        }

        /// Deregistra l'agente se c'è: un'istanza in corso viene terminata dal
        /// sistema — per questo l'interruttore ferma prima il daemon.
        fn unregister(&self) -> Result<(), Error> {
            match self.agent.status()? {
                Part::Registered { .. } | Part::RequiresApproval => self.agent.unregister(),
                Part::Absent
                | Part::Unavailable(_)
                | Part::Incompatible { .. }
                | Part::Legacy { .. } => Ok(()),
            }
        }

        /// Il Launch Agent di una versione precedente non deve restare accanto
        /// all'agente: all'accesso avvierebbe una seconda istanza, che il lock
        /// della radice fa uscire con un errore. Se non si può togliere
        /// l'errore lo dice, e lo stato resta da riparare.
        fn clear_legacy(&self) -> Result<(), Error> {
            if self.legacy_present()? {
                self.remove_legacy()?;
            }
            Ok(())
        }
    }

    impl Registration for Bundled {
        fn status(&self) -> Result<Part, Error> {
            let agent = self.agent.status()?;
            if self.legacy_present()? {
                return Ok(Part::Legacy {
                    detail: self.directory.join(LEGACY_FILE).display().to_string(),
                });
            }
            Ok(agent)
        }

        fn install(&self) -> Result<(), Error> {
            super::super::refuse_elevated()?;
            self.register()?;
            self.clear_legacy()
        }

        fn remove(&self) -> Result<(), Error> {
            super::super::refuse_elevated()?;
            self.unregister()?;
            // Con l'interruttore spento il daemon non deve partire all'accesso
            // da nessuna delle due strade.
            self.clear_legacy()
        }

        /// Registrare l'agente avvia subito un daemon — quello nuovo, al posto
        /// di quello in corso — e deregistrarlo termina quello in corso:
        /// quando la registrazione sta per cambiare davvero, un daemon che
        /// risponde è fermato prima in modo ordinato, e se poi non cambia
        /// torna com'era.
        fn set(&self, enabled: bool, daemon: &mut dyn DaemonControl) -> Result<(), Error> {
            super::super::refuse_elevated()?;
            let handover = handover(&self.agent.status()?, enabled, daemon.occupied());
            change_with_daemon(handover == Handover::Stop, daemon, || {
                if enabled {
                    self.register()
                } else {
                    self.unregister()
                }
            })?;
            self.clear_legacy()
        }

        fn stops_daemon(&self) -> bool {
            true
        }
    }

    #[cfg(test)]
    mod tests {
        use std::path::{Path, PathBuf};

        use objc2_service_management::{
            kSMErrorAlreadyRegistered, kSMErrorInvalidSignature, kSMErrorJobNotFound,
            kSMErrorJobPlistNotFound, kSMErrorLaunchDeniedByUser,
        };

        use super::super::super::{Part, Unavailable};
        use super::super::code;
        use super::Agent;

        /// I codici scritti in [`code`] sono quelli dell'SDK.
        #[test]
        fn the_codes_are_those_of_the_sdk() {
            assert_eq!(code::INVALID_SIGNATURE, kSMErrorInvalidSignature);
            assert_eq!(code::JOB_NOT_FOUND, kSMErrorJobNotFound);
            assert_eq!(code::JOB_PLIST_NOT_FOUND, kSMErrorJobPlistNotFound);
            assert_eq!(code::LAUNCH_DENIED_BY_USER, kSMErrorLaunchDeniedByUser);
            assert_eq!(code::ALREADY_REGISTERED, kSMErrorAlreadyRegistered);
        }

        /// Fuori da un pacchetto `.app` — l'eseguibile di `cargo`, qui — il
        /// servizio non si chiama: lo stato lo dice, e registrare o
        /// deregistrare è un errore, mai una chiamata.
        #[test]
        fn outside_a_bundle_the_service_is_not_called() {
            let outside = Agent::new(Path::new("/Users/me/target/debug/totum-desktop"));
            assert_eq!(
                outside.status().expect("stato"),
                Part::Unavailable(Unavailable::NotInBundle)
            );
            let refused = outside.register().expect_err("non si registra");
            assert!(
                matches!(refused, super::super::Error::Detail(_)),
                "{refused:?}"
            );
            let refused = outside.unregister().expect_err("non si deregistra");
            assert!(
                matches!(refused, super::super::Error::Detail(_)),
                "{refused:?}"
            );

            // In un pacchetto l'eseguibile dell'agente è quello del pacchetto.
            let inside = Agent::new(Path::new(
                "/Users/a/Applications/Totum.app/Contents/MacOS/totum-desktop",
            ));
            assert_eq!(
                inside.program,
                PathBuf::from("/Users/a/Applications/Totum.app/Contents/MacOS/totum-daemon")
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        Handover, LABEL, LEGACY_FILE, Launched, PLIST, PROGRAM, ServiceError, ServiceStatus,
        handover, part, registered, unregistered,
    };
    use crate::autostart::{Error, Part, Unavailable};
    use crate::daemon::ErrorKind;

    fn refusal(code: u32) -> Option<ServiceError> {
        Some(ServiceError {
            code: Some(code),
            description: format!("rifiuto {code}"),
        })
    }

    fn category(error: &Error) -> (ErrorKind, String) {
        (error.kind(), error.to_string())
    }

    #[test]
    fn the_states_of_the_service_take_their_place_in_the_switch() {
        let program = Path::new("/Applications/Totum.app/Contents/MacOS/totum-daemon");
        for (status, expected) in [
            (
                ServiceStatus::ENABLED,
                Part::Registered {
                    program: program.to_path_buf(),
                },
            ),
            (ServiceStatus::NOT_REGISTERED, Part::Absent),
            (ServiceStatus::REQUIRES_APPROVAL, Part::RequiresApproval),
        ] {
            assert_eq!(
                part(status, program).expect("stato"),
                expected,
                "{status:?}"
            );
        }
        // Il plist non è nel pacchetto: un errore che dice di installare
        // Totum di nuovo, con la sua categoria.
        let missing = part(ServiceStatus::NOT_FOUND, program).expect_err("plist assente");
        assert!(matches!(missing, Error::AgentMissing));
        assert_eq!(category(&missing).0, ErrorKind::AgentMissing);
        // Uno stato che questo sistema conosce e noi no non si inventa.
        let unknown = part(ServiceStatus(9), program).expect_err("stato sconosciuto");
        assert_eq!(category(&unknown).0, ErrorKind::Autostart);
        assert!(category(&unknown).1.contains('9'));
    }

    #[test]
    fn already_registered_and_already_removed_are_successes() {
        // Una registrazione nuova ha fatto partire il daemon; «già
        // registrato» è riuscito e non ha fatto partire nulla.
        assert_eq!(registered(None).expect("registrato"), Launched::Yes);
        assert_eq!(
            registered(refusal(super::code::ALREADY_REGISTERED)).expect("già registrato"),
            Launched::No
        );
        assert!(unregistered(None).is_ok());
        assert!(unregistered(refusal(super::code::JOB_NOT_FOUND)).is_ok());
    }

    #[test]
    fn the_daemon_is_stopped_only_when_the_registration_is_about_to_change() {
        let absent = Part::Absent;
        let on: Part = Part::Registered {
            program: PathBuf::new(),
        };
        // Accendere con l'agente assente: registrarlo avvia un daemon, e
        // quello che risponde è fermato prima; se non risponde, nulla.
        assert_eq!(handover(&absent, true, true), Handover::Stop);
        assert_eq!(handover(&absent, true, false), Handover::Leave);
        // Accendere con l'agente già registrato — anche spento in Impostazioni
        // di Sistema, dove registrarlo di nuovo non si tenta — non cambia
        // nulla, e il daemon non si tocca.
        assert_eq!(handover(&on, true, true), Handover::Leave);
        assert_eq!(
            handover(&Part::RequiresApproval, true, true),
            Handover::Leave
        );
        // Spegnere con l'agente registrato lo termina: il daemon è fermato
        // prima, in modo ordinato.
        assert_eq!(handover(&on, false, true), Handover::Stop);
        assert_eq!(
            handover(&Part::RequiresApproval, false, true),
            Handover::Stop
        );
        assert_eq!(handover(&on, false, false), Handover::Leave);
        // Spegnere con l'agente assente, e altrove: nulla.
        assert_eq!(handover(&absent, false, true), Handover::Leave);
        for elsewhere in [
            Part::Unavailable(Unavailable::NotInBundle),
            Part::Unavailable(Unavailable::UnsupportedSystem),
            Part::Incompatible {
                detail: String::new(),
            },
            Part::Legacy {
                detail: String::new(),
            },
        ] {
            assert_eq!(handover(&elsewhere, true, true), Handover::Leave);
            assert_eq!(handover(&elsewhere, false, true), Handover::Leave);
        }
    }

    #[test]
    fn the_refusals_the_user_can_act_on_have_their_category() {
        let denied = registered(refusal(super::code::LAUNCH_DENIED_BY_USER))
            .expect_err("l'utente non ha approvato");
        assert!(matches!(denied, Error::AgentDenied));
        assert_eq!(category(&denied).0, ErrorKind::AutostartApproval);

        let unsigned =
            registered(refusal(super::code::INVALID_SIGNATURE)).expect_err("firma non valida");
        assert!(matches!(unsigned, Error::AgentSignature));
        assert_eq!(category(&unsigned).0, ErrorKind::AgentSignature);

        // Deregistrare un agente che l'utente non ha approvato lo dice allo
        // stesso modo.
        let denied = unregistered(refusal(super::code::LAUNCH_DENIED_BY_USER))
            .expect_err("l'utente non ha approvato");
        assert!(matches!(denied, Error::AgentDenied));
        assert_eq!(category(&denied).0, ErrorKind::AutostartApproval);

        // «Plist non trovato» vale per registrare; nel deregistrare no.
        let missing =
            registered(refusal(super::code::JOB_PLIST_NOT_FOUND)).expect_err("plist assente");
        assert!(matches!(missing, Error::AgentMissing));
        assert_eq!(category(&missing).0, ErrorKind::AgentMissing);
        assert!(category(&missing).1.contains(PLIST));
        let plain = unregistered(refusal(super::code::JOB_PLIST_NOT_FOUND))
            .expect_err("un rifiuto qualunque");
        assert_eq!(
            category(&plain),
            (ErrorKind::Autostart, "rifiuto 8".to_owned())
        );
    }

    #[test]
    fn the_other_refusals_carry_the_description_of_the_system() {
        // Un rifiuto senza categoria propria: il servizio lo spiega, e il
        // testo è quello con cui il sistema lo spiega all'utente.
        let other = ServiceError {
            code: Some(2),
            description: "An error of the service".to_owned(),
        };
        let expected = (ErrorKind::Autostart, "An error of the service".to_owned());
        assert_eq!(
            category(&registered(Some(other.clone())).expect_err("rifiuto")),
            expected
        );
        assert_eq!(
            category(&unregistered(Some(other)).expect_err("rifiuto")),
            expected
        );
        // Un errore di un altro dominio non ha un codice che si capisca:
        // resta la descrizione.
        let foreign = ServiceError {
            code: None,
            description: "Operation not permitted".to_owned(),
        };
        let expected = (ErrorKind::Autostart, "Operation not permitted".to_owned());
        assert_eq!(
            category(&registered(Some(foreign.clone())).expect_err("rifiuto")),
            expected
        );
        assert_eq!(
            category(&unregistered(Some(foreign)).expect_err("rifiuto")),
            expected
        );
        // `InvalidSignature` ha una categoria nel registrare, non nel togliere.
        assert_eq!(
            category(&unregistered(refusal(super::code::INVALID_SIGNATURE)).expect_err("rifiuto")),
            (ErrorKind::Autostart, "rifiuto 3".to_owned())
        );
    }

    /// Le coppie chiave–valore del dizionario del plist, con i valori
    /// composti cominciati dall'elemento che li apre.
    fn entries(document: &str) -> Vec<(&str, &str)> {
        let lines: Vec<&str> = document.lines().map(str::trim).collect();
        let mut found = Vec::new();
        for (index, line) in lines.iter().enumerate() {
            if let Some(key) = line
                .strip_prefix("<key>")
                .and_then(|rest| rest.strip_suffix("</key>"))
            {
                found.push((key, lines.get(index + 1).copied().unwrap_or("")));
            }
        }
        found
    }

    #[test]
    fn the_plist_of_the_repository_is_the_one_of_the_agent() {
        let document = super::PLIST_DOCUMENT;
        let label = format!("<string>{LABEL}</string>");
        assert_eq!(
            entries(document),
            [
                ("Label", label.as_str()),
                (
                    "BundleProgram",
                    "<string>Contents/MacOS/totum-daemon</string>"
                ),
                ("AssociatedBundleIdentifiers", "<array>"),
                ("RunAtLoad", "<true/>"),
            ]
        );
        // Come l'agente di oggi: all'accesso, senza essere riavviato quando esce.
        assert!(!document.contains("KeepAlive"));
        // L'eseguibile è relativo al pacchetto, non un percorso assoluto, e
        // non è `Program` né `ProgramArguments`, che lo sostituirebbero.
        assert!(!document.contains("<key>Program</key>"));
        assert!(!document.contains("ProgramArguments"));
        assert!(!document.contains("/Applications"));
        assert!(document.contains("<string>com.homun.totum</string>"));
        // Le due etichette sono distinte: il Launch Agent della libreria e
        // l'agente non si contendono la stessa.
        assert!(!document.contains("app.homun.totum.daemon"));
        assert_eq!(PLIST, format!("{LABEL}.plist"));
        assert_eq!(LEGACY_FILE, "app.homun.totum.daemon.plist");
        assert_ne!(PLIST, LEGACY_FILE);
        // Il binario è quello che DA2 cerca accanto all'applicazione. Su
        // Windows il nome porta `.exe`, che nel pacchetto di macOS non c'è.
        let daemon = crate::daemon::DAEMON_FILE_NAME.trim_end_matches(".exe");
        assert_eq!(PROGRAM, format!("Contents/MacOS/{daemon}"));
        // Quel tanto di XML che si legge: la dichiarazione in testa, una
        // radice chiusa alla fine e nessuna riga vuota dopo.
        assert!(document.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
        assert!(document.ends_with("</plist>\n"));
        assert_eq!(
            document.matches("<dict>").count(),
            document.matches("</dict>").count()
        );
        assert_eq!(
            document.matches("<array>").count(),
            document.matches("</array>").count()
        );
    }

    /// Il Launch Agent di DA5 accanto alla registrazione in pacchetto: conta
    /// come presente e da riparare finché c'è, e accendere e spegnere lo
    /// tolgono. L'agente, fuori da un pacchetto, non si chiede mai.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_legacy_launch_agent_counts_as_present_until_it_is_removed() {
        use std::sync::atomic::{AtomicU32, Ordering};

        use totum_daemon::autostart::Layout;

        use super::Bundled;
        use crate::autostart::agent::platform::Agent;
        use crate::autostart::{AskedDaemon, Registration, combine};
        use crate::daemon::DaemonError;

        static NEXT: AtomicU32 = AtomicU32::new(0);
        let scratch = std::env::temp_dir().join(format!(
            "totum-desktop-agent-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&scratch);
        let agents = scratch.join("Library/LaunchAgents");
        std::fs::create_dir_all(&agents).expect("cartella di prova");
        let legacy = agents.join(LEGACY_FILE);
        let bundled = Bundled::new(
            Layout::launch_agent(agents.clone()),
            Agent::new(Path::new("/Users/me/target/debug/totum-desktop")),
        );

        // Nessun Launch Agent: lo stato è quello dell'agente, che qui non si
        // può avere, e l'interruttore non ferma nulla.
        assert_eq!(
            bundled.status().expect("stato"),
            Part::Unavailable(Unavailable::NotInBundle)
        );
        assert!(Registration::stops_daemon(&bundled));
        let mut daemon = AskedDaemon::new(true);
        Registration::set(&bundled, false, &mut daemon).expect("nulla da fermare");
        assert_eq!(daemon.stops(), 0);
        bundled.install().expect("nulla da registrare");
        assert!(!legacy.exists());

        // Il Launch Agent di DA5, scritto dalle primitive della libreria come
        // fa `totum autostart install`.
        let installed = crate::autostart::daemon::Daemon::new(
            Layout::launch_agent(agents.clone()),
            std::sync::Arc::new(|| {
                Ok::<PathBuf, DaemonError>(PathBuf::from(
                    "/Applications/Totum.app/Contents/MacOS/totum-daemon",
                ))
            }),
        );
        installed.install().expect("Launch Agent di prova");
        assert!(legacy.is_file());
        // Conta come presente e da riparare: lo dice con il suo percorso, e
        // l'interruttore resta acceso.
        let state = Part::Legacy {
            detail: legacy.display().to_string(),
        };
        assert_eq!(bundled.status().expect("stato"), state);
        let app = PathBuf::from("/Applications/Totum.app/Contents/MacOS/totum-desktop");
        let view = combine(&Ok(state), &Ok(Part::Registered { program: app }));
        assert!(view.enabled && view.partial, "{view:?}");

        // Accendere: con l'agente fuori da un pacchetto non si registra nulla
        // e non si ferma il daemon — e il Launch Agent se ne va.
        Registration::set(&bundled, true, &mut daemon).expect("nulla da fermare");
        assert_eq!(daemon.stops(), 0);
        bundled.install().expect("accensione");
        assert!(!legacy.exists());
        assert_eq!(
            bundled.status().expect("stato"),
            Part::Unavailable(Unavailable::NotInBundle)
        );

        // Spegnere toglie il Launch Agent, e nemmeno allora c'è da fermare.
        installed
            .install()
            .expect("Launch Agent di prova, di nuovo");
        assert!(legacy.is_file());
        Registration::set(&bundled, false, &mut daemon).expect("nulla da fermare");
        assert_eq!(daemon.stops(), 0);
        bundled.remove().expect("spegnimento");
        assert!(!legacy.exists());
        let mut names: Vec<String> = std::fs::read_dir(&agents)
            .expect("cartella")
            .map(|entry| {
                entry
                    .expect("voce")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        assert!(names.is_empty(), "{names:?}");
        // Senza daemon da governare le registrazioni si cambiano lo stesso.
        let mut none = crate::autostart::NoDaemon;
        bundled.remove().expect("spegnimento");
        Registration::set(&bundled, true, &mut none).expect("nulla da governare");
        std::fs::remove_dir_all(&scratch).ok();
    }
}
