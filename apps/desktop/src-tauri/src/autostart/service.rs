//! La registrazione dell'applicazione su macOS 13 e successivi:
//! `SMAppService.mainApp` (DA5).
//!
//! È il meccanismo attuale di Apple per l'elemento di accesso di un'applicazione:
//! la registrazione è per account, l'applicazione compare con il proprio nome
//! in Impostazioni di Sistema › Elementi login e l'utente può spegnerla da lì.
//! Quello stato — `requiresApproval` — è dichiarato e mostrato: Totum non
//! finge di poterlo cambiare e accompagna l'utente dove si cambia. Le API
//! esigono un pacchetto firmato: fuori da un pacchetto `.app`, come in
//! sviluppo, la registrazione non si tenta affatto.
//!
//! Il daemon, da DA7e, ha il suo agente nello stesso servizio
//! ([`super::agent`]); fuori da un pacchetto resta sul Launch Agent scritto
//! dalla libreria, come in DA5.

use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};

use objc2_service_management::{SMAppService, SMAppServiceStatus};

use super::bundle::in_bundle;
use super::{Error, Part, Registration, Unavailable};

// `SMAppService` esiste da macOS 13. Su un sistema precedente la classe
// manca nel runtime Objective-C: si chiede a lui, con la funzione che
// consulta il registro delle classi, invece di chiamarlo e andare incontro a
// un'eccezione. Nessuna dipendenza nuova: è la dichiarazione di una funzione
// di sistema, come `SO_PEERCRED` nel canale di Linux.
#[link(name = "objc", kind = "dylib")]
unsafe extern "C" {
    /// La classe con il nome dato, terminato da NUL, oppure NULL se il
    /// sistema non la ha.
    fn objc_getClass(name: *const c_char) -> *mut c_void;
}

/// La registrazione dell'applicazione principale come elemento di accesso.
pub(super) struct MainApp {
    executable: PathBuf,
}

impl MainApp {
    pub(super) fn new(executable: &Path) -> Self {
        Self {
            executable: executable.to_path_buf(),
        }
    }

    /// Lo stato del servizio, o perché qui non si può chiedere.
    ///
    /// L'ordine è quello della specifica: prima il pacchetto, poi il sistema,
    /// e soltanto allora il servizio. Fuori da un pacchetto `.app` nessuna
    /// chiamata a `SMAppService` avviene.
    fn service_status(&self) -> Result<Part, Error> {
        if !in_bundle(&self.executable) {
            return Ok(Part::Unavailable(Unavailable::NotInBundle));
        }
        if !available() {
            return Ok(Part::Unavailable(Unavailable::UnsupportedSystem));
        }
        // SAFETY: il metodo è di classe, non prende argomenti e restituisce
        // un oggetto nuovo che vive finché questa espressione non finisce.
        let status = unsafe { SMAppService::mainAppService().status() };
        if status == SMAppServiceStatus::Enabled {
            Ok(Part::Registered {
                program: self.executable.clone(),
            })
        } else if status == SMAppServiceStatus::NotRegistered {
            Ok(Part::Absent)
        } else if status == SMAppServiceStatus::RequiresApproval {
            Ok(Part::RequiresApproval)
        } else if status == SMAppServiceStatus::NotFound {
            // Il servizio non trova l'applicazione: un pacchetto senza quello
            // che gli serve, e non uno stato da inventare.
            Err(Error::Detail(
                "SMAppService.mainApp: il sistema non trova l'elemento di accesso di Totum"
                    .to_owned(),
            ))
        } else {
            // Uno stato che questo sistema conosce e noi no: non si inventa.
            Err(Error::Detail(format!(
                "SMAppService.mainApp: stato {status:?} non riconosciuto"
            )))
        }
    }
}

impl Registration for MainApp {
    fn status(&self) -> Result<Part, Error> {
        self.service_status()
    }

    fn install(&self) -> Result<(), Error> {
        super::refuse_elevated()?;
        match self.service_status()? {
            // Già registrata: anche se l'utente non l'ha approvata, perché
            // registrarla di nuovo non cambierebbe la sua scelta. E dove non
            // si può registrare non si tenta.
            // Il servizio non ha stati intermedi: o c'è o non c'è.
            Part::Registered { .. }
            | Part::RequiresApproval
            | Part::Unavailable(_)
            | Part::Incompatible { .. }
            | Part::Legacy { .. } => Ok(()),
            Part::Absent => {
                // SAFETY: il metodo non prende argomenti; l'eventuale errore
                // è un oggetto nuovo, che vive finché non ne è letto il testo.
                // Il testo è quello con cui il sistema lo spiega all'utente.
                unsafe { SMAppService::mainAppService().registerAndReturnError() }
                    .map_err(|error| Error::Detail(error.localizedDescription().to_string()))
            }
        }
    }

    fn remove(&self) -> Result<(), Error> {
        super::refuse_elevated()?;
        match self.service_status()? {
            Part::Absent
            | Part::Unavailable(_)
            | Part::Incompatible { .. }
            | Part::Legacy { .. } => Ok(()),
            Part::Registered { .. } | Part::RequiresApproval => {
                // SAFETY: come `registerAndReturnError`.
                unsafe { SMAppService::mainAppService().unregisterAndReturnError() }
                    .map_err(|error| Error::Detail(error.localizedDescription().to_string()))
            }
        }
    }
}

/// Apre Impostazioni di Sistema sugli elementi di accesso, dove l'utente
/// riaccende Totum. Come la registrazione, soltanto da un pacchetto.
pub(super) fn open_system_settings(executable: &Path) -> Result<(), Error> {
    if !in_bundle(executable) || !available() {
        return Ok(());
    }
    // SAFETY: il metodo è di classe e non prende argomenti né restituisce
    // nulla: affida al sistema l'apertura e ritorna subito.
    unsafe { SMAppService::openSystemSettingsLoginItems() };
    Ok(())
}

/// Il sistema ha `SMAppService`: lo chiedono l'elemento di accesso
/// dell'applicazione e, da DA7e, l'agente del daemon.
pub(super) fn available() -> bool {
    // SAFETY: la stringa è un letterale terminato da NUL; la funzione legge
    // soltanto il registro delle classi e restituisce NULL se la classe manca.
    !unsafe { objc_getClass(c"SMAppService".as_ptr()) }.is_null()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{MainApp, Registration};
    use crate::autostart::{Part, Unavailable};

    /// Fuori da un pacchetto `.app` — l'eseguibile di `cargo`, qui — la
    /// registrazione non si tenta: lo stato lo dice e cambiare non fa nulla.
    /// `SMAppService` non viene chiamato.
    #[test]
    fn outside_a_bundle_the_registration_is_not_attempted() {
        let outside = MainApp::new(Path::new("/Users/me/target/debug/totum-desktop"));
        let expected = Part::Unavailable(Unavailable::NotInBundle);
        assert_eq!(outside.status().expect("stato"), expected);
        outside
            .install()
            .expect("fuori da un pacchetto non si tenta");
        outside
            .remove()
            .expect("fuori da un pacchetto non si tenta");
        assert_eq!(outside.status().expect("stato"), expected);
    }
}
