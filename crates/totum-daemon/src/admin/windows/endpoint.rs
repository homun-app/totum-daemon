//! Nome di pipe per account con le sue istanze.
//!
//! Le primitive del backend Windows sono comuni ai due endpoint del daemon e
//! si specializzano sulla tipologia ([`EndpointKind`]): cambiano il prefisso del
//! nome della pipe e il limite delle istanze; il codice non è duplicato. La
//! pipe amministrativa (D5.3, 8 istanze) serve una richiesta e una risposta per
//! connessione; quella del controller (M3.3, 4 istanze) tiene aperta ogni
//! connessione per ore.
//!
//! - **Nome.** `\\.\pipe\<prefisso>-<SID>`, con il SID letto dal token del
//!   processo: la pipe vive nel namespace globale del sistema, non nella radice
//!   di stato, quindi il nome è per account. Nessuna variabile d'ambiente o
//!   opzione può cambiarlo.
//! - **Sicurezza.** A ogni istanza è passata la stessa DACL esplicita e
//!   protetta, costruita una sola volta: un solo controllo completo per il SID
//!   dell'utente.
//! - **Prima istanza.** L'apertura crea la prima istanza con
//!   `FILE_FLAG_FIRST_PIPE_INSTANCE`: un nome già esistente produce
//!   [`AdminError::PipeOccupied`], senza rimozione né terminazione, perché
//!   l'oggetto non è mai di Totum se non l'ha creato Totum. La prima istanza è
//!   trattenuta fino a [`PipeEndpoint::instances`], che la restituisce insieme
//!   alle altre quando il servizio parte.
//! - **Istanze successive.** [`PipeEndpoint::instances`] crea le istanze
//!   mancanti, fino al limite dichiarato, tutte con la stessa DACL. Un client
//!   che le trova tutte connesse vede la pipe occupata: è così che il limite
//!   di connessioni è imposto, senza rifiuti applicativi.
//! - **Residui.** Un processo terminato lascia al massimo handle che il kernel
//!   chiude: non ci sono residui, evidenze o stati ambigui da riclassificare.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use crate::platform;

use super::AdminError;
use super::name;
use super::pipe::{self, Pipe};
use super::security::PipeSecurity;
use crate::admin::EndpointKind;

/// Nome di pipe per account, con la prima istanza già creata.
#[derive(Debug)]
pub(crate) struct PipeEndpoint {
    name: OsString,
    path: PathBuf,
    sid: String,
    security: PipeSecurity,
    /// Tetto di istanze del nome: è il limite di connessioni servite.
    max_instances: usize,
    /// Prima istanza, creata dall'apertura e ceduta da [`Self::instances`].
    first: Mutex<Option<Pipe>>,
}

impl PipeEndpoint {
    /// Apre il nome della tipologia creandone la prima istanza, esclusiva.
    ///
    /// `max_instances` è il numero di istanze che il nome ammette e che
    /// [`Self::instances`] restituisce: il limite di connessioni servite
    /// contemporaneamente.
    pub(crate) fn bind(kind: EndpointKind, max_instances: usize) -> Result<Self, AdminError> {
        let sid = platform::current_user_sid().map_err(AdminError::Platform)?;
        let name = name::pipe_name(kind, &sid)?;
        Self::open(name, sid, max_instances)
    }

    /// Come [`Self::bind`], per un nome scelto dalla prova.
    ///
    /// Il nome per account è unico nel sistema: una prova che tiene aperta una
    /// pipe fino alla fine del processo — un listener, per esempio — non può
    /// usare il nome vero senza escludere ogni altra prova dello stesso
    /// processo. La DACL è quella dell'account che esegue la prova.
    #[cfg(test)]
    pub(crate) fn bind_test_name(
        name: impl Into<OsString>,
        max_instances: usize,
    ) -> Result<Self, AdminError> {
        let sid = platform::current_user_sid().map_err(AdminError::Platform)?;
        Self::open(name.into(), sid, max_instances)
    }

    fn open(name: OsString, sid: String, max_instances: usize) -> Result<Self, AdminError> {
        let path = PathBuf::from(&name);
        let security = PipeSecurity::new(&sid)?;
        let first =
            Pipe::create(&name, true, &security.attributes(), max_instances).map_err(|error| {
                if pipe::first_instance_error(&error) {
                    AdminError::PipeOccupied {
                        endpoint: path.clone(),
                    }
                } else {
                    AdminError::PipeCreate {
                        endpoint: path.clone(),
                        detail: error.to_string(),
                    }
                }
            })?;
        Ok(Self {
            name,
            path,
            sid,
            security,
            max_instances,
            first: Mutex::new(Some(first)),
        })
    }

    /// Nome completo della pipe, come viene annunciato e scoperto.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// SID dell'account per cui la pipe è aperta: è quello che il server
    /// richiede al client impersonato.
    pub(crate) fn sid(&self) -> &str {
        &self.sid
    }

    /// Tutte le istanze del nome, la prima per prima, pronte per attendere una
    /// connessione.
    ///
    /// Va chiamata una sola volta, quando il servizio parte: la prima istanza è
    /// ceduta qui e non è disponibile una seconda volta. Le altre sono create
    /// adesso con la stessa DACL e lo stesso tetto; se una non si crea, le
    /// istanze già pronte vengono rilasciate con l'errore.
    pub(crate) fn instances(&self) -> Result<Vec<Pipe>, AdminError> {
        let first = self
            .first
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .ok_or_else(|| AdminError::PipeCreate {
                endpoint: self.path.clone(),
                detail: "prima istanza già consumata".to_owned(),
            })?;
        let mut pipes = Vec::with_capacity(self.max_instances);
        pipes.push(first);
        for _ in 1..self.max_instances {
            let pipe = Pipe::create(
                OsStr::new(&self.name),
                false,
                &self.security.attributes(),
                self.max_instances,
            )
            .map_err(|error| AdminError::PipeCreate {
                endpoint: self.path.clone(),
                detail: error.to_string(),
            })?;
            pipes.push(pipe);
        }
        Ok(pipes)
    }
}
