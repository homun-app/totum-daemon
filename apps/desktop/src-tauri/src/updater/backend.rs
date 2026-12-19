//! Il backend degli aggiornamenti: l'astrazione di controllo, download e
//! installazione ([`Backend`]) e il vero, il plugin ufficiale di Tauri
//! ([`Real`]).
//!
//! Le funzioni qui sono bloccanti e girano fuori dal thread dell'interfaccia:
//! le asincrone del plugin sono attese con `block_on` dal thread di lavoro
//! che le chiama. Il backend vero non ha opzioni: gli indirizzi sono quelli dei
//! canali e la chiave pubblica è quella del pacchetto — un pacchetto senza
//! chiave non controlla, lo decide chi lo costruisce —; una prova lo costruisce
//! con una chiave generata nella prova e un indirizzo locale, dal costruttore
//! che esiste soltanto nelle prove.
//!
//! Il processo è l'unico a parlare col plugin: la webview non ha il permesso
//! di nessuno dei suoi comandi.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use tauri::{AppHandle, Runtime, Url};
use tauri_plugin_updater::{Updater, UpdaterExt};

use super::{Channel, Error, Kind, Release};

/// Quanto attendere la risposta del manifest.
pub(crate) const CHECK_TIMEOUT: Duration = Duration::from_secs(60);

/// Quanto attendere il pacchetto per intero: qualche decina di megabyte, ma
/// una connessione lenta deve potercela fare.
pub(crate) const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Controllo, download e installazione di un aggiornamento.
pub(crate) trait Backend: Send + Sync + 'static {
    /// L'aggiornamento come lo tiene il backend: il plugin ha il suo `Update`,
    /// da cui scarica e installa.
    type Release: Clone + Send + Sync + 'static;

    /// Cerca sul canale: `None` se non c'è un aggiornamento più nuovo di
    /// questa versione.
    fn check(&self, channel: Channel) -> Result<Option<Found<Self::Release>>, Error>;

    /// Scarica e verifica il pacchetto; `progress` riceve i byte ricevuti e il
    /// totale atteso, quando il server lo dichiara.
    fn download(
        &self,
        found: &Found<Self::Release>,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<Package<Self::Release>, Error>;

    /// Installa il pacchetto già verificato.
    fn install(&self, package: &Package<Self::Release>) -> Result<(), Error>;

    /// Riavvia l'applicazione: in produzione non ritorna.
    fn restart(&self) -> Result<(), Error>;
}

/// Un aggiornamento trovato sul canale.
#[derive(Clone)]
pub(crate) struct Found<R> {
    pub release: Release,
    pub inner: R,
}

impl<R> fmt::Debug for Found<R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Found")
            .field("release", &self.release)
            .finish_non_exhaustive()
    }
}

/// Un pacchetto scaricato e verificato, pronto da installare.
#[derive(Clone)]
pub(crate) struct Package<R> {
    pub release: Release,
    pub bytes: Vec<u8>,
    pub inner: R,
}

impl<R> fmt::Debug for Package<R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Package")
            .field("release", &self.release)
            .field("bytes", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

/// Il backend vero: il plugin di Tauri, con la chiave pubblica del pacchetto.
pub(crate) struct Real<R: Runtime> {
    app: AppHandle<R>,
    pubkey: String,
    /// L'indirizzo del manifest di un canale: in produzione quelli fissi di
    /// [`Channel`]; la prova del backend vero, da un'applicazione finta, gliene
    /// dà uno locale — non esiste una variabile d'ambiente che li cambi.
    manifest: Arc<dyn Fn(Channel) -> String + Send + Sync>,
}

impl<R: Runtime> Clone for Real<R> {
    fn clone(&self) -> Self {
        Self {
            app: self.app.clone(),
            pubkey: self.pubkey.clone(),
            manifest: Arc::clone(&self.manifest),
        }
    }
}

impl<R: Runtime> Real<R> {
    /// Il plugin dell'applicazione con la chiave pubblica data: è il contenuto
    /// di `plugins.updater.pubkey`.
    pub(crate) fn new(app: AppHandle<R>, pubkey: String) -> Self {
        Self {
            app,
            pubkey,
            manifest: Arc::new(|channel| channel.manifest().to_owned()),
        }
    }

    /// Come [`Self::new`], con gli indirizzi dei manifest dati: lo usa la
    /// prova del backend vero, e nient'altro.
    #[cfg(test)]
    pub(crate) fn with_manifests(
        app: AppHandle<R>,
        pubkey: String,
        manifest: impl Fn(Channel) -> String + Send + Sync + 'static,
    ) -> Self {
        Self {
            app,
            pubkey,
            manifest: Arc::new(manifest),
        }
    }

    /// L'`Updater` del plugin sul canale: l'indirizzo è quello del canale, la
    /// chiave quella del pacchetto e la scadenza quella del manifest. Il
    /// confronto delle versioni è quello del plugin, senza override: si installa
    /// soltanto una versione maggiore. `requireSignedVersion` e l'installazione
    /// passiva di Windows stanno nella configurazione del plugin.
    fn updater(&self, channel: Channel) -> Result<Updater, Error> {
        let address = (self.manifest)(channel);
        let endpoint: Url = address.parse().map_err(|error| {
            Error::internal(format!(
                "l'indirizzo del canale {address} non è valido: {error}"
            ))
        })?;
        self.app
            .updater_builder()
            .pubkey(self.pubkey.clone())
            .timeout(CHECK_TIMEOUT)
            .endpoints(vec![endpoint])
            .map_err(|error| classify(&error, Phase::Check))?
            .build()
            .map_err(|error| classify(&error, Phase::Check))
    }
}

impl<R: Runtime> Backend for Real<R> {
    type Release = tauri_plugin_updater::Update;

    fn check(&self, channel: Channel) -> Result<Option<Found<Self::Release>>, Error> {
        let updater = self.updater(channel)?;
        let found = tauri::async_runtime::block_on(updater.check())
            .map_err(|error| classify(&error, Phase::Check))?;
        Ok(found.map(|update| {
            let release = Release {
                version: update.version.clone(),
                // La data è quella del manifest, com'è scritta: le note no.
                date: update
                    .raw_json
                    .get("pub_date")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
            };
            Found {
                release,
                inner: update,
            }
        }))
    }

    fn download(
        &self,
        found: &Found<Self::Release>,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<Package<Self::Release>, Error> {
        // La scadenza del controllo non passa all'aggiornamento trovato.
        let mut update = found.inner.clone();
        update.timeout = Some(DOWNLOAD_TIMEOUT);
        let mut forwarded = |received: usize, total: Option<u64>| {
            progress(u64::try_from(received).unwrap_or(u64::MAX), total);
        };
        // `download` verifica la firma con la chiave pubblica prima di restituire
        // i byte.
        let bytes = tauri::async_runtime::block_on(update.download(&mut forwarded, || {}))
            .map_err(|error| classify(&error, Phase::Download))?;
        Ok(Package {
            release: found.release.clone(),
            bytes,
            inner: update,
        })
    }

    fn install(&self, package: &Package<Self::Release>) -> Result<(), Error> {
        // Verifica di nuovo i byte, poi: su Windows avvia l'installer e termina
        // il processo; su macOS e su Linux sostituisce il pacchetto e ritorna.
        package
            .inner
            .install(&package.bytes)
            .map_err(|error| classify(&error, Phase::Install))
    }

    fn restart(&self) -> Result<(), Error> {
        self.app.restart()
    }
}

/// In quale passo è avvenuto un errore del plugin: lo stesso errore dice cose
/// diverse se il pacchetto si stava installando.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Check,
    Download,
    Install,
}

/// Un errore del plugin come lo vede l'utente: una categoria, che l'interfaccia
/// traduce in una frase, e il testo tecnico come dettaglio — che resta sullo
/// standard error, mai da solo davanti all'utente.
pub(crate) fn classify(error: &tauri_plugin_updater::Error, phase: Phase) -> Error {
    use tauri_plugin_updater::Error as Updater;
    let kind = match error {
        // Rete o server: la richiesta, una risposta che non è un manifest, un
        // manifest che non si comprende.
        Updater::Reqwest(_)
        | Updater::Network(_)
        | Updater::ReleaseNotFound
        | Updater::Serialization(_)
        | Updater::Semver(_) => Kind::Network,
        // Un manifest senza la piattaforma di questa installazione, o un sistema
        // o un'architettura che il plugin non conosce.
        Updater::TargetNotFound(_)
        | Updater::TargetsNotFound(_)
        | Updater::UnsupportedArch
        | Updater::UnsupportedOs => Kind::Unsupported,
        // La firma: non verifica, non è di questa chiave, o non porta la versione
        // che il manifest annuncia.
        Updater::Minisign(_)
        | Updater::SignedVersionMismatch { .. }
        | Updater::MissingSignedVersion
        | Updater::Base64(_)
        | Updater::SignatureUtf8(_) => Kind::Unverified,
        // L'autenticazione chiesta su Linux, annullata.
        Updater::AuthenticationFailed => Kind::Authentication,
        // L'installazione: i file temporanei, l'archivio, il pacchetto di
        // sistema, il pacchetto precedente che non è tornato al suo posto.
        Updater::TempDirNotOnSameMountPoint
        | Updater::TempDirNotFound
        | Updater::PreviousAppNotRestored(_)
        | Updater::BinaryNotFoundInArchive
        | Updater::DebInstallFailed
        | Updater::PackageInstallFailed
        | Updater::InvalidUpdaterFormat
        | Updater::FailedToDetermineExtractPath => Kind::InstallFailed,
        // L'archivio ZIP dell'installer: il plugin lo apre con la sua feature
        // `zip`, accesa dalle feature predefinite con cui è dipendenza.
        #[cfg(target_os = "windows")]
        Updater::Extract(_) => Kind::InstallFailed,
        // Un errore di I/O mentre installa è l'installazione fallita — la
        // cartella che non si può scrivere, per esempio —; altrove è un guasto
        // dell'applicazione.
        Updater::Io(_) if phase == Phase::Install => Kind::InstallFailed,
        // Il resto è dell'applicazione: la configurazione, un'intestazione, una
        // data.
        Updater::Io(_)
        | Updater::EmptyEndpoints
        | Updater::UrlParse(_)
        | Updater::Http(_)
        | Updater::InvalidHeaderValue(_)
        | Updater::InvalidHeaderName(_)
        | Updater::FormatDate
        | Updater::Tauri(_) => Kind::Internal,
        _ => Kind::Internal,
    };
    Error::Failed {
        kind,
        message: error.to_string(),
    }
}
