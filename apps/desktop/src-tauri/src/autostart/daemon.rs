//! La registrazione del daemon: le primitive della libreria che già usano
//! `totum autostart install|remove|status`, sul binario `totum-daemon` trovato
//! come in DA2.
//!
//! L'applicazione non riscrive Launch Agent, unità systemd o valore `Run` del
//! daemon: chiama la libreria, così i due strumenti lasciano gli stessi
//! oggetti, riconosciuti entrambi. Il binario si risolve soltanto al momento
//! di registrarlo, così lo stato si legge anche dove il binario non c'è.

use std::path::PathBuf;
use std::sync::Arc;

use totum_daemon::autostart::{Autostart, AutostartError, Layout, Status};

use super::{Error, Part, Registration, Unavailable};
use crate::daemon::ErrorKind;
use crate::daemon::error::DaemonError;

/// Trova il binario del daemon, come fa l'avvio: in produzione la variabile
/// `TOTUM_DAEMON_BIN` in sviluppo oppure `totum-daemon` accanto
/// all'eseguibile, nelle prove un percorso fisso.
type Binary = Arc<dyn Fn() -> Result<PathBuf, DaemonError> + Send + Sync>;

pub(super) struct Daemon {
    autostart: Autostart,
    /// La cartella degli oggetti della registrazione, per le diagnosi: la
    /// libreria non nomina la cartella di uno stato incompatibile.
    directory: PathBuf,
    binary: Binary,
}

impl Daemon {
    /// Le primitive sul layout dato — quello dell'account in produzione, uno
    /// su cartella temporanea nelle prove — e il modo di trovare il binario.
    pub(super) fn new(layout: Layout, binary: Binary) -> Self {
        Self {
            directory: layout.directory().to_path_buf(),
            autostart: Autostart::new(layout),
            binary,
        }
    }
}

impl Registration for Daemon {
    fn status(&self) -> Result<Part, Error> {
        Ok(match self.autostart.status().map_err(Error::Daemon)? {
            Status::Registered { program } => Part::Registered { program },
            Status::Absent => Part::Absent,
            // La libreria non distingue un oggetto estraneo da una
            // registrazione di Totum rimasta incompleta: entrambi occupano il
            // posto senza essere una registrazione che funziona.
            Status::Incompatible { detail } => Part::Incompatible {
                // La libreria non nomina la cartella: la dice il percorso
                // dell'oggetto, come per i rifiuti delle modifiche.
                detail: format!("{}: {detail}", self.directory.display()),
            },
            Status::Unavailable { .. } => Part::Unavailable(Unavailable::UnsupportedSystem),
        })
    }

    fn install(&self) -> Result<(), Error> {
        let binary = (self.binary)().map_err(Error::from)?;
        self.autostart
            .install(&binary)
            .map(|_| ())
            .map_err(|failure| Error::Daemon(*failure.error))
    }

    fn remove(&self) -> Result<(), Error> {
        self.autostart
            .remove()
            .map(|_| ())
            .map_err(|failure| Error::Daemon(*failure.error))
    }
}

/// La categoria di un rifiuto delle primitive della libreria.
///
/// Un oggetto estraneo o non sicuro al posto della registrazione ha una
/// categoria propria — dice che qualcos'altro occupa il nome di Totum —,
/// l'esecuzione elevata e il sistema senza meccanismo le loro; il resto è la
/// registrazione che non è riuscita.
pub(super) fn kind(error: &AutostartError) -> ErrorKind {
    use AutostartError::{
        ChangedDuringRegistration, ElevatedExecution, IncompatibleObject, InvalidEnvironment,
        InvalidProgram, Io, MissingEnvironment, NotRepresentable, Platform, Unavailable,
        UnsafeObject, UnsupportedPlatform,
    };

    match error {
        ElevatedExecution => ErrorKind::Elevated,
        IncompatibleObject { .. } | UnsafeObject { .. } => ErrorKind::AutostartForeign,
        UnsupportedPlatform | Unavailable { .. } => ErrorKind::Unsupported,
        Platform(error) => super::platform_kind(error),
        MissingEnvironment { .. }
        | InvalidEnvironment { .. }
        | InvalidProgram { .. }
        | NotRepresentable { .. }
        | ChangedDuringRegistration { .. }
        | Io { .. } => ErrorKind::Autostart,
    }
}
