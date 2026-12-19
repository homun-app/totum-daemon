//! Le preferenze dell'applicazione (DA4): `settings.json` nella cartella di
//! configurazione dell'applicazione, letto all'avvio e scritto in modo atomico.
//!
//! Il documento è `{ "schemaVersion": 1, "language": …, "appearance": …,
//! "notifications": { … }, "onboarding": … }` e si legge in modo tollerante: un
//! documento di un altro schema, illeggibile o che non è un oggetto vale come
//! assente — i valori iniziali, senza errore bloccante — mentre dentro uno
//! schema compreso ogni campo mancante o non valido prende il proprio valore
//! iniziale e i campi sconosciuti vengono ignorati.
//!
//! Da DA5 il documento porta anche lo stato del primo avvio — `onboarding`,
//! `pending` finché il benvenuto non è completato o saltato — che cambia
//! soltanto con [`Store::set_onboarding`] e mai da un cambiamento delle altre
//! preferenze.
//!
//! Da DA7c porta ciò che la pagina «What's new» ricorda: `knownVersion`, la
//! versione le cui note sono state viste l'ultima volta, e `installedVersion`
//! con `installedAtMs`, la versione avviata su questo account e quando lo è
//! stata la prima volta. Cambiano soltanto con [`Store::observe_version`], a
//! ogni avvio, e [`Store::set_known_version`], quando la pagina si apre: mai
//! da un cambiamento delle altre preferenze.
//!
//! Da DA7d porta le preferenze sugli aggiornamenti — `updates`, con il canale
//! e il download automatico — e ciò che il processo ricorda dei controlli, che
//! cambia soltanto da [`Store::record_update`] e [`Store::set_announced_update`]:
//! `lastUpdateCheck`, `pendingUpdate` e `announcedUpdate`. `hookVersion` è la
//! versione dell'applicazione che ha composto la copia dell'hook di Claude Code
//! ([`Store::set_hook_version`]).
//!
//! La lingua dell'interfaccia è decisa qui, in un solo posto, perché la webview
//! e i testi nativi — menu dell'icona, titoli delle finestre, notifiche —
//! devono dire la stessa cosa: con `system` si usa la prima lingua preferita
//! del sistema che sia fra quelle incluse, altrimenti l'inglese. L'aspetto è
//! invece applicato dalla webview con `data-theme` sulla radice.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::{AtomicU32, Ordering};

use serde::{Deserialize, Serialize};

use crate::updater::Channel;

/// Nome del documento nella cartella di configurazione dell'applicazione.
pub const FILE: &str = "settings.json";

/// Versione dello schema scritta e compresa.
pub const SCHEMA_VERSION: u32 = 1;

/// La lingua in uso quando quella scelta non si può avere.
pub const DEFAULT_LANGUAGE: &str = "en";

/// Le lingue incluse nell'applicazione (AD-052): nessuna si scarica.
pub const INSTALLED: [&str; 2] = ["en", "it"];

/// Quanti nomi temporanei provare prima di rinunciare: quelli di una corsa
/// precedente con lo stesso `pid` non si sovrascrivono, si saltano.
const MAX_TEMPORARY_ATTEMPTS: u32 = 16;

static NEXT_TEMPORARY: AtomicU32 = AtomicU32::new(0);

/// La lingua dell'interfaccia: una di quelle incluse, oppure quella di sistema
/// quando è inclusa.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    System,
    En,
    It,
}

/// L'aspetto dell'interfaccia.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    System,
    Light,
    Dark,
}

/// Il primo avvio (DA5): il benvenuto è `pending` finché l'utente non lo
/// completa o non lo salta, e allora la finestra si apre a ogni avvio.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Onboarding {
    Pending,
    Done,
}

/// Il benvenuto aspetta l'utente: è il valore iniziale e vale per un documento
/// che non dice nulla — la prima esecuzione, o una preferenza scritta da una
/// versione che non lo conosceva.
impl Default for Onboarding {
    fn default() -> Self {
        Self::Pending
    }
}

/// Le notifiche che l'utente può spegnere. Quella del telefono che aspetta la
/// conferma non c'è: resta sempre accesa.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationPreferences {
    pub agent_wont_start: bool,
    pub daemon_stopped: bool,
}

/// I valori iniziali: tutto acceso.
impl Default for NotificationPreferences {
    fn default() -> Self {
        Self {
            agent_wont_start: true,
            daemon_stopped: true,
        }
    }
}

/// Le preferenze sugli aggiornamenti (DA7d): il canale e il download
/// automatico. Ciò che il processo ricorda dei controlli sta accanto, nel
/// documento, e cambia soltanto dai comandi suoi.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePreferences {
    /// `stable` oppure `beta`.
    #[serde(default)]
    pub channel: Channel,
    /// Scaricare e verificare l'aggiornamento appena un controllo lo trova.
    #[serde(default = "yes")]
    pub auto_download: bool,
}

/// Il canale predefinito.
impl Default for Channel {
    fn default() -> Self {
        Self::Stable
    }
}

/// Stable, con il download automatico.
impl Default for UpdatePreferences {
    fn default() -> Self {
        Self {
            channel: Channel::Stable,
            auto_download: true,
        }
    }
}

fn yes() -> bool {
    true
}

/// Le preferenze persistite.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub schema_version: u32,
    pub language: Language,
    pub appearance: Appearance,
    pub notifications: NotificationPreferences,
    pub onboarding: Onboarding,
    /// La versione le cui note sono state viste l'ultima volta (DA7c); `None`
    /// alla prima esecuzione in assoluto. Finché differisce da quella in
    /// esecuzione la pagina «What's new» non è ancora stata vista.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_version: Option<String>,
    /// La versione avviata su questo account (DA7c) e quando lo è stata la
    /// prima volta, in millisecondi dall'epoca: è la data mostrata come
    /// «installed» e dice se questo è il primo avvio della versione.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_at_ms: Option<u64>,
    /// Le preferenze sugli aggiornamenti (DA7d).
    #[serde(default)]
    pub updates: UpdatePreferences,
    /// Quando è riuscito l'ultimo controllo degli aggiornamenti (DA7d), in
    /// millisecondi dall'epoca; `None` se non c'è mai stato.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_update_check: Option<u64>,
    /// La versione di un aggiornamento trovato da un controllo e non ancora
    /// installata (DA7d): al lancio si cerca di nuovo, perché i byte del
    /// pacchetto non sopravvivono alla chiusura.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_update: Option<String>,
    /// La versione il cui pacchetto pronto è già stata annunciata con una
    /// notifica (DA7d): una volta per versione, finché resta da installare.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub announced_update: Option<String>,
    /// La versione dell'applicazione che ha composto la copia dell'hook di
    /// Claude Code nel marketplace locale (DA7d): diversa da quella in
    /// esecuzione, la riga di Agents lo dice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_version: Option<String>,
}

/// I valori iniziali: inglese, aspetto di sistema, tutto acceso, benvenuto in
/// attesa, nessuna versione nota, aggiornamenti da Stable con il download
/// automatico.
impl Default for Settings {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            language: Language::En,
            appearance: Appearance::System,
            notifications: NotificationPreferences::default(),
            onboarding: Onboarding::Pending,
            known_version: None,
            installed_version: None,
            installed_at_ms: None,
            updates: UpdatePreferences::default(),
            last_update_check: None,
            pending_update: None,
            announced_update: None,
            hook_version: None,
        }
    }
}

/// Ciò che la webview manda per cambiare le preferenze: tutto tranne lo
/// schema, che mette il processo, e tranne ciò che cambia soltanto dai
/// comandi suoi — il primo avvio, ciò che la pagina «What's new» ricorda e ciò
/// che gli aggiornamenti ricordano —, che nessuna finestra riscrive per
/// sbaglio: [`Self::into_settings`] li porta avanti da `kept`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    pub language: Language,
    pub appearance: Appearance,
    pub notifications: NotificationPreferences,
    pub updates: UpdatePreferences,
}

impl SettingsPatch {
    /// Le preferenze dal cambiamento, con lo stato del primo avvio, le versioni
    /// ricordate e lo stato dei controlli come sono in `kept`.
    pub fn into_settings(self, kept: &Settings) -> Settings {
        Settings {
            schema_version: SCHEMA_VERSION,
            language: self.language,
            appearance: self.appearance,
            notifications: self.notifications,
            onboarding: kept.onboarding,
            known_version: kept.known_version.clone(),
            installed_version: kept.installed_version.clone(),
            installed_at_ms: kept.installed_at_ms,
            updates: self.updates,
            last_update_check: kept.last_update_check,
            pending_update: kept.pending_update.clone(),
            announced_update: kept.announced_update.clone(),
            hook_version: kept.hook_version.clone(),
        }
    }
}

/// Le preferenze come le vede la webview: quelle persistite, la lingua davvero
/// in uso, le lingue preferite dal sistema e, da DA7c, se la pagina «What's
/// new» aspetta di essere vista per la versione in esecuzione.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    pub language: Language,
    pub appearance: Appearance,
    pub notifications: NotificationPreferences,
    pub onboarding: Onboarding,
    /// `en` oppure `it`: quella scelta, oppure quella di sistema se è inclusa,
    /// altrimenti l'inglese.
    pub effective_language: String,
    /// Le lingue preferite sul sistema, ridotte al sottotag primario.
    pub system_languages: Vec<String>,
    /// La versione le cui note sono state viste non è quella in esecuzione:
    /// la voce «What's new» porta il puntino.
    pub whats_new_unseen: bool,
    /// Il canale e il download automatico (DA7d).
    pub updates: UpdatePreferences,
}

impl SettingsView {
    pub fn of(settings: &Settings) -> Self {
        let system = system_languages();
        Self {
            language: settings.language,
            appearance: settings.appearance,
            notifications: settings.notifications,
            onboarding: settings.onboarding,
            effective_language: effective_language(settings.language, &system).to_owned(),
            system_languages: system,
            whats_new_unseen: settings.whats_new_pending(crate::VERSION),
            updates: settings.updates,
        }
    }
}

impl Settings {
    /// La pagina «What's new» non è ancora stata vista per la versione in
    /// esecuzione: c'è una versione nota e non è questa. Alla prima esecuzione
    /// in assoluto non c'è nulla da segnalare.
    pub fn whats_new_pending(&self, running: &str) -> bool {
        self.known_version
            .as_deref()
            .is_some_and(|known| known != running)
    }

    /// Legge il documento in modo tollerante: ciò che non si comprende vale
    /// come assente e non è mai un errore.
    pub fn parse(document: &[u8]) -> Self {
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(document) else {
            return Self::default();
        };
        let Some(object) = value.as_object() else {
            return Self::default();
        };
        // Un documento di un altro schema non si interpreta: i campi potrebbero
        // avere un altro significato.
        let version = object
            .get("schemaVersion")
            .and_then(serde_json::Value::as_u64);
        if version != Some(u64::from(SCHEMA_VERSION)) {
            return Self::default();
        }
        let mut settings = Self::default();
        settings.language = known(object, "language").unwrap_or(settings.language);
        settings.appearance = known(object, "appearance").unwrap_or(settings.appearance);
        settings.onboarding = known(object, "onboarding").unwrap_or(settings.onboarding);
        // DA7c: ciò che la pagina «What's new» ricorda. Un campo che manca o
        // non è nella sua forma vale come assente: il prossimo avvio o la
        // prossima apertura della pagina lo riscrive.
        settings.known_version = text(object, "knownVersion");
        settings.installed_version = text(object, "installedVersion");
        settings.installed_at_ms = object
            .get("installedAtMs")
            .and_then(serde_json::Value::as_u64);
        // DA7d: le preferenze sugli aggiornamenti e ciò che il processo ricorda
        // dei controlli e della copia dell'hook, letti allo stesso modo.
        if let Some(updates) = object.get("updates").and_then(|value| value.as_object()) {
            settings.updates.channel =
                known(updates, "channel").unwrap_or(settings.updates.channel);
            settings.updates.auto_download =
                flag(updates, "autoDownload").unwrap_or(settings.updates.auto_download);
        }
        settings.last_update_check = object
            .get("lastUpdateCheck")
            .and_then(serde_json::Value::as_u64);
        settings.pending_update = text(object, "pendingUpdate");
        settings.announced_update = text(object, "announcedUpdate");
        settings.hook_version = text(object, "hookVersion");
        if let Some(notifications) = object
            .get("notifications")
            .and_then(|value| value.as_object())
        {
            settings.notifications.agent_wont_start =
                flag(notifications, "agentWontStart").unwrap_or(true);
            settings.notifications.daemon_stopped =
                flag(notifications, "daemonStopped").unwrap_or(true);
        }
        settings
    }

    /// Il documento dalla cartella data: assente, illeggibile o rovinato, si
    /// parte dai valori iniziali.
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .map(|bytes| Self::parse(&bytes))
            .unwrap_or_default()
    }

    /// Il documento come viene scritto.
    pub fn to_json(&self) -> String {
        let mut document = serde_json::to_string_pretty(self).unwrap_or_default();
        document.push('\n');
        document
    }

    /// Scrive il documento in modo atomico: un temporaneo nella stessa
    /// cartella, sincronizzato e poi rinominato sopra il file. Chi legge trova
    /// sempre un documento intero, mai una scrittura a metà; il temporaneo
    /// sparisce se qualcosa fallisce.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let directory = path
            .parent()
            .filter(|directory| !directory.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(directory)?;
        let bytes = self.to_json();
        let mut opened = None;
        for _ in 0..MAX_TEMPORARY_ATTEMPTS {
            let temporary = directory.join(format!(
                ".{FILE}.{}.{}.tmp",
                std::process::id(),
                NEXT_TEMPORARY.fetch_add(1, Ordering::Relaxed)
            ));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)
            {
                Ok(file) => {
                    opened = Some((file, temporary));
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        let (mut file, temporary) = opened.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::AlreadyExists,
                "i nomi temporanei di settings.json sono esauriti",
            )
        })?;
        let mut outcome = file
            .write_all(bytes.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        if outcome.is_ok() {
            outcome = fs::rename(&temporary, path);
        }
        if let Err(error) = outcome {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
        // La voce di directory, dove il sistema la sincronizza: un tentativo
        // senza garanzia, perché le preferenze non sono un segreto né un journal.
        #[cfg(unix)]
        if let Ok(handle) = fs::File::open(directory) {
            let _ = handle.sync_all();
        }
        Ok(())
    }
}

/// Un campo del documento, se c'è con uno dei valori compresi.
fn known<T: for<'de> Deserialize<'de>>(
    object: &serde_json::Map<String, serde_json::Value>,
    name: &str,
) -> Option<T> {
    object
        .get(name)
        .and_then(|value| serde_json::from_value(value.clone()).ok())
}

/// Un campo booleano del documento; `None` se manca o non è un booleano.
fn flag(object: &serde_json::Map<String, serde_json::Value>, name: &str) -> Option<bool> {
    object.get(name).and_then(serde_json::Value::as_bool)
}

/// Un campo di testo del documento: `None` se manca, non è una stringa o è
/// vuoto.
fn text(object: &serde_json::Map<String, serde_json::Value>, name: &str) -> Option<String> {
    object
        .get(name)
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
}

/// La lingua davvero in uso: quella scelta, oppure la prima fra le preferite
/// del sistema che sia inclusa, altrimenti l'inglese.
pub fn effective_language(language: Language, system: &[String]) -> &'static str {
    match language {
        Language::En => "en",
        Language::It => "it",
        Language::System => system
            .iter()
            .find_map(|code| {
                INSTALLED
                    .iter()
                    .copied()
                    .find(|installed| installed == code)
            })
            .unwrap_or(DEFAULT_LANGUAGE),
    }
}

/// Le lingue preferite dall'utente su questo sistema, nell'ordine delle
/// preferite e ridotte al sottotag primario in minuscolo (`it-IT` diventa
/// `it`): è ciò che serve a decidere se la lingua di sistema è inclusa.
///
/// Nessuna dipendenza nuova: macOS espone la lista delle preferenze con
/// CoreFoundation, Linux e gli altri sistemi Unix leggono le variabili di
/// ambiente del linguaggio e Windows chiede la lingua dell'utente, con le
/// funzioni di sistema dichiarate qui, come `SO_PEERCRED` nel canale di Linux.
pub fn system_languages() -> Vec<String> {
    system::preferred()
        .into_iter()
        .filter_map(|tag| primary_subtag(&tag))
        .collect()
}

/// Il sottotag primario di un'etichetta di lingua: `it_IT.UTF-8`, `it-IT` e
/// `it` danno `it`; la localizzazione di POSIX (`C`, `POSIX`) non è una lingua.
pub(crate) fn primary_subtag(tag: &str) -> Option<String> {
    let primary = tag
        .split(['-', '_', '.', '@'])
        .next()?
        .trim()
        .to_lowercase();
    if primary.is_empty() || primary == "c" || primary == "posix" {
        None
    } else {
        Some(primary)
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::ffi::{CStr, c_char, c_long, c_void};

    /// `kCFStringEncodingUTF8`.
    const UTF8: u32 = 0x0800_0100;

    /// Un'etichetta di lingua sta in pochi byte: oltre, non è un'etichetta.
    const TAG_BYTES: usize = 64;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        /// Le lingue preferite dall'utente, in ordine di preferenza: un
        /// `CFArrayRef` di `CFStringRef`, da rilasciare.
        fn CFLocaleCopyPreferredLanguages() -> *const c_void;
        fn CFArrayGetCount(array: *const c_void) -> c_long;
        fn CFArrayGetValueAtIndex(array: *const c_void, index: c_long) -> *const c_void;
        fn CFStringGetCString(
            string: *const c_void,
            buffer: *mut c_char,
            size: c_long,
            encoding: u32,
        ) -> u8;
        fn CFRelease(value: *const c_void);
    }

    pub fn preferred() -> Vec<String> {
        // SAFETY: la funzione non prende argomenti e restituisce un array
        // nuovo, che viene rilasciato qui sotto qualunque cosa accada.
        let languages = unsafe { CFLocaleCopyPreferredLanguages() };
        if languages.is_null() {
            return Vec::new();
        }
        let mut tags = Vec::new();
        // SAFETY: l'array è quello appena ottenuto e gli indici vanno da zero
        // al suo conteggio meno uno; ogni elemento è una `CFStringRef` che vive
        // finché vive l'array. `CFStringGetCString` scrive al più `TAG_BYTES`
        // byte nel buffer, che è vivo per tutta la chiamata, e chiude con NUL
        // quando riesce.
        unsafe {
            for index in 0..CFArrayGetCount(languages) {
                let string = CFArrayGetValueAtIndex(languages, index);
                if string.is_null() {
                    continue;
                }
                let mut buffer = [0 as c_char; TAG_BYTES];
                if CFStringGetCString(string, buffer.as_mut_ptr(), buffer.len() as c_long, UTF8)
                    != 0
                    && let Ok(tag) = CStr::from_ptr(buffer.as_ptr()).to_str()
                {
                    tags.push(tag.to_owned());
                }
            }
            CFRelease(languages);
        }
        tags
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod system {
    use super::primary_subtag;

    /// Le variabili del linguaggio, dalla più specifica: `LANGUAGE` è una
    /// lista di preferenze separata da `:`, le altre una sola localizzazione.
    const VARIABLES: [&str; 4] = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"];

    pub fn preferred() -> Vec<String> {
        for name in VARIABLES {
            let Some(value) = std::env::var_os(name) else {
                continue;
            };
            let value = value.to_string_lossy();
            let candidates: Vec<String> = if name == "LANGUAGE" {
                value.split(':').map(str::to_owned).collect()
            } else {
                vec![value.into_owned()]
            };
            let tags: Vec<String> = candidates
                .into_iter()
                .filter(|tag| primary_subtag(tag).is_some())
                .collect();
            if !tags.is_empty() {
                return tags;
            }
        }
        Vec::new()
    }
}

#[cfg(windows)]
mod system {
    /// `LOCALE_NAME_MAX_LENGTH`, terminatore compreso.
    const LOCALE_NAME_BYTES: usize = 85;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// Il nome della localizzazione dell'utente, in UTF-16 e con il
        /// terminatore; restituisce la sua lunghezza, zero se fallisce.
        fn GetUserDefaultLocaleName(name: *mut u16, count: i32) -> i32;
    }

    pub fn preferred() -> Vec<String> {
        let mut buffer = [0u16; LOCALE_NAME_BYTES];
        // SAFETY: il buffer è vivo per tutta la chiamata e la lunghezza dichiarata
        // è la sua: la funzione scrive al più tanti caratteri quanti il buffer.
        let length = unsafe { GetUserDefaultLocaleName(buffer.as_mut_ptr(), buffer.len() as i32) };
        // Zero è il fallimento, uno il nome vuoto: il solo terminatore.
        if length <= 1 {
            return Vec::new();
        }
        let name = String::from_utf16_lossy(&buffer[..length as usize - 1]);
        vec![name]
    }
}

#[cfg(not(any(unix, windows)))]
mod system {
    pub fn preferred() -> Vec<String> {
        Vec::new()
    }
}

/// Le preferenze in memoria, condivise fra i comandi, il menu dell'icona e le
/// notifiche.
pub struct Store {
    path: PathBuf,
    settings: Mutex<Settings>,
}

impl Store {
    /// Legge il documento dal percorso dato e da lì in poi lo tiene in memoria.
    pub fn load(path: PathBuf) -> Self {
        Self {
            settings: Mutex::new(Settings::load(&path)),
            path,
        }
    }

    /// Il documento sul disco.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Le preferenze correnti.
    pub fn current(&self) -> Settings {
        locked(&self.settings).clone()
    }

    /// Le preferenze correnti come le vede la webview: con la lingua davvero in
    /// uso, che è anche quella dei testi nativi.
    pub fn view(&self) -> SettingsView {
        SettingsView::of(&self.current())
    }

    /// Sostituisce le preferenze in memoria, dopo che la scrittura è riuscita,
    /// e restituisce come le vede la webview.
    pub fn replace(&self, settings: Settings) -> SettingsView {
        let view = SettingsView::of(&settings);
        *locked(&self.settings) = settings;
        view
    }

    /// Cambia lo stato del primo avvio (DA5): il documento è scritto prima, e
    /// soltanto se la scrittura riesce la preferenza cambia. È l'unico modo
    /// per farlo: `settings_set` porta sempre avanti quella corrente.
    pub fn set_onboarding(&self, onboarding: Onboarding) -> io::Result<SettingsView> {
        let mut settings = self.current();
        settings.onboarding = onboarding;
        settings.save(&self.path)?;
        Ok(self.replace(settings))
    }

    /// Il confronto di ogni avvio fra la versione in esecuzione e quella nota
    /// (DA7c), con `now_ms` l'istante dell'orologio. La prima esecuzione di
    /// una versione scrive quando è stata avviata la prima volta; la prima
    /// esecuzione in assoluto scrive anche la versione nota, senza nulla da
    /// segnalare. Il documento è scritto prima e, soltanto se la scrittura
    /// riesce, le preferenze cambiano; la decisione — che cosa c'è da
    /// annunciare — vale comunque per questa esecuzione, e l'eventuale errore
    /// della scrittura torna al chiamante.
    pub fn observe_version(&self, running: &str, now_ms: u64) -> (Observed, io::Result<()>) {
        let mut settings = self.current();
        let known = settings.known_version.clone();
        let first_launch = settings.installed_version.as_deref() != Some(running);
        let observed = match &known {
            None => Observed::FirstRun,
            Some(known) if first_launch && known != running => Observed::Updated,
            Some(_) => Observed::Current,
        };
        // Nulla da scrivere: la versione è nota e la sua installazione è
        // già ricordata.
        if !first_launch && known.is_some() {
            return (observed, Ok(()));
        }
        if first_launch {
            settings.installed_version = Some(running.to_owned());
            settings.installed_at_ms = Some(now_ms);
        }
        if known.is_none() {
            settings.known_version = Some(running.to_owned());
        }
        let saved = settings.save(&self.path);
        if saved.is_ok() {
            self.replace(settings);
        }
        (observed, saved)
    }

    /// La pagina «What's new» è stata aperta (DA7c): la versione in esecuzione
    /// diventa quella nota, e il puntino sparisce. `None` se lo era già:
    /// niente da scrivere e niente da annunciare.
    pub fn set_known_version(&self, version: &str) -> io::Result<Option<SettingsView>> {
        if self.current().known_version.as_deref() == Some(version) {
            return Ok(None);
        }
        let mut settings = self.current();
        settings.known_version = Some(version.to_owned());
        settings.save(&self.path)?;
        Ok(Some(self.replace(settings)))
    }

    /// Un controllo degli aggiornamenti è finito (DA7d): `checked_at_ms` è
    /// l'istante di quello riuscito — `None` lascia il precedente — e
    /// `pending` la versione trovata e non installata, se c'è. Senza più
    /// niente da installare si dimentica anche l'annuncio già fatto. `None` se
    /// non c'era nulla da cambiare.
    pub fn record_update(
        &self,
        checked_at_ms: Option<u64>,
        pending: Option<&str>,
    ) -> io::Result<Option<SettingsView>> {
        let mut settings = self.current();
        if checked_at_ms.is_none() && settings.pending_update.as_deref() == pending {
            return Ok(None);
        }
        if let Some(checked_at_ms) = checked_at_ms {
            settings.last_update_check = Some(checked_at_ms);
        }
        settings.pending_update = pending.map(str::to_owned);
        if pending.is_none() {
            settings.announced_update = None;
        }
        settings.save(&self.path)?;
        Ok(Some(self.replace(settings)))
    }

    /// Il pacchetto pronto di una versione è stato annunciato con una
    /// notifica (DA7d). `None` se lo era già.
    pub fn set_announced_update(&self, version: Option<&str>) -> io::Result<Option<SettingsView>> {
        let mut settings = self.current();
        if settings.announced_update.as_deref() == version {
            return Ok(None);
        }
        settings.announced_update = version.map(str::to_owned);
        settings.save(&self.path)?;
        Ok(Some(self.replace(settings)))
    }

    /// La copia dell'hook di Claude Code è stata composta da questa versione
    /// dell'applicazione (DA7d). `None` se lo era già.
    pub fn set_hook_version(&self, version: &str) -> io::Result<Option<SettingsView>> {
        let mut settings = self.current();
        if settings.hook_version.as_deref() == Some(version) {
            return Ok(None);
        }
        settings.hook_version = Some(version.to_owned());
        settings.save(&self.path)?;
        Ok(Some(self.replace(settings)))
    }
}

/// Che cosa l'avvio ha trovato confrontando la versione in esecuzione con
/// quella nota (DA7c).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observed {
    /// La prima esecuzione in assoluto: la versione è scritta, senza nulla da
    /// segnalare.
    FirstRun,
    /// La prima esecuzione di una versione diversa da quella nota — un
    /// aggiornamento, o un ritorno a una versione precedente.
    Updated,
    /// Nulla di nuovo: la versione era già nota, oppure era già stata avviata.
    Current,
}

impl Observed {
    /// Se l'avvio ha da annunciare una versione installata: una volta per
    /// versione, alla sua prima esecuzione, e mai alla prima in assoluto.
    pub fn announce(self) -> bool {
        self == Self::Updated
    }
}

// Le callback dell'interfaccia non hanno un chiamante a cui restituire un
// errore: un lock avvelenato da un altro thread si usa lo stesso.
fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    use serde_json::json;

    use super::{
        Appearance, Channel, DEFAULT_LANGUAGE, FILE, INSTALLED, Language, NotificationPreferences,
        Observed, Onboarding, Settings, SettingsPatch, SettingsView, Store, UpdatePreferences,
        effective_language, primary_subtag, system_languages,
    };

    static NEXT: AtomicU32 = AtomicU32::new(0);

    /// Una cartella di prova univoca, mai la configurazione reale.
    fn scratch() -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "totum-desktop-settings-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("cartella di prova");
        directory
    }

    fn italian() -> Settings {
        Settings {
            language: Language::It,
            appearance: Appearance::Dark,
            notifications: NotificationPreferences {
                agent_wont_start: false,
                daemon_stopped: true,
            },
            ..Settings::default()
        }
    }

    /// La decisione dell'avvio, con la scrittura riuscita: l'errore di I/O
    /// non si confronta, ma non deve esserci.
    fn decision(result: (Observed, std::io::Result<()>)) -> Observed {
        assert!(result.1.is_ok(), "{:?}", result.1);
        result.0
    }

    #[test]
    fn the_initial_values_are_english_system_appearance_and_everything_on() {
        let settings = Settings::default();
        assert_eq!(settings.schema_version, 1);
        assert_eq!(settings.language, Language::En);
        assert_eq!(settings.appearance, Appearance::System);
        assert!(settings.notifications.agent_wont_start);
        assert!(settings.notifications.daemon_stopped);
        assert_eq!(settings.onboarding, Onboarding::Pending);
        // DA7d: Stable e download automatico; nessun controllo ancora.
        assert_eq!(settings.updates.channel, Channel::Stable);
        assert!(settings.updates.auto_download);
        assert_eq!(settings.last_update_check, None);
        assert_eq!(settings.pending_update, None);
        assert_eq!(settings.announced_update, None);
        assert_eq!(settings.hook_version, None);
    }

    #[test]
    fn the_wire_names_are_the_schema_of_the_specification() {
        let document: serde_json::Value =
            serde_json::from_str(&italian().to_json()).expect("documento valido");
        assert_eq!(
            document,
            json!({
                "schemaVersion": 1,
                "language": "it",
                "appearance": "dark",
                "notifications": { "agentWontStart": false, "daemonStopped": true },
                "onboarding": "pending",
                "updates": { "channel": "stable", "autoDownload": true }
            })
        );
        assert!(italian().to_json().ends_with("}\n"));
        // La webview riceve gli stessi nomi, più ciò che serve a mostrarli. Il
        // primo avvio, ciò che «What's new» ricorda e ciò che gli aggiornamenti
        // ricordano restano quelli che sono.
        let updates = UpdatePreferences {
            channel: Channel::Beta,
            auto_download: false,
        };
        let patch = SettingsPatch {
            language: Language::System,
            appearance: Appearance::Light,
            notifications: NotificationPreferences::default(),
            updates,
        };
        let done = patch.into_settings(&Settings {
            onboarding: Onboarding::Done,
            known_version: Some("0.1.0".to_owned()),
            installed_version: Some("0.1.0".to_owned()),
            installed_at_ms: Some(5),
            last_update_check: Some(7),
            pending_update: Some("0.2.0".to_owned()),
            announced_update: Some("0.2.0".to_owned()),
            hook_version: Some("0.1.0".to_owned()),
            ..Settings::default()
        });
        assert_eq!(done.schema_version, 1);
        assert_eq!(done.onboarding, Onboarding::Done);
        assert_eq!(done.known_version.as_deref(), Some("0.1.0"));
        assert_eq!(done.installed_version.as_deref(), Some("0.1.0"));
        assert_eq!(done.installed_at_ms, Some(5));
        assert_eq!(done.language, Language::System);
        assert_eq!(done.updates, updates);
        assert_eq!(done.last_update_check, Some(7));
        assert_eq!(done.pending_update.as_deref(), Some("0.2.0"));
        assert_eq!(done.announced_update.as_deref(), Some("0.2.0"));
        assert_eq!(done.hook_version.as_deref(), Some("0.1.0"));
        // Sul filo: il canale in minuscolo, e il download automatico.
        let json = serde_json::to_value(updates).expect("serializzabile");
        assert_eq!(json, json!({ "channel": "beta", "autoDownload": false }));
        let view = SettingsView {
            language: Language::System,
            appearance: Appearance::Light,
            notifications: NotificationPreferences::default(),
            onboarding: Onboarding::Done,
            effective_language: "it".to_owned(),
            system_languages: vec!["fr".to_owned(), "it-IT".to_owned()],
            whats_new_unseen: false,
            updates,
        };
        let json = serde_json::to_value(&view).expect("serializzabile");
        assert_eq!(json["language"], "system");
        assert_eq!(json["appearance"], "light");
        assert_eq!(json["notifications"]["agentWontStart"], true);
        assert_eq!(json["effectiveLanguage"], "it");
        assert_eq!(json["systemLanguages"], json!(["fr", "it-IT"]));
        assert_eq!(json["onboarding"], "done");
        assert_eq!(json["whatsNewUnseen"], false);
        assert_eq!(
            json["updates"],
            json!({ "channel": "beta", "autoDownload": false })
        );
        // Ciò che DA7c ricorda entra nel documento soltanto quando c'è.
        let known = Settings {
            known_version: Some("0.1.0".to_owned()),
            installed_version: Some("0.1.0".to_owned()),
            installed_at_ms: Some(1_766_090_000_000),
            ..Settings::default()
        };
        let json = serde_json::to_value(&known).expect("serializzabile");
        assert_eq!(json["knownVersion"], "0.1.0");
        assert_eq!(json["installedVersion"], "0.1.0");
        assert_eq!(json["installedAtMs"], 1_766_090_000_000_u64);
        assert!(!SettingsView::of(&known).whats_new_unseen);
    }

    #[test]
    fn the_known_version_is_read_tolerantly_and_the_page_is_unseen_until_it_matches() {
        // Un documento che non dice nulla — di una versione che non lo
        // conosceva — non ha nessuna versione nota.
        let settings = Settings::parse(br#"{"schemaVersion":1}"#);
        assert_eq!(settings.known_version, None);
        assert_eq!(settings.installed_version, None);
        assert_eq!(settings.installed_at_ms, None);
        assert!(!settings.whats_new_pending(crate::VERSION));
        // Un campo che manca o non è nella sua forma vale come assente.
        for document in [
            json!({ "schemaVersion": 1, "knownVersion": null }),
            json!({ "schemaVersion": 1, "knownVersion": 7 }),
            json!({ "schemaVersion": 1, "knownVersion": "  " }),
            json!({ "schemaVersion": 1, "knownVersion": ["0.1.0"] }),
        ] {
            assert_eq!(
                Settings::parse(document.to_string().as_bytes()).known_version,
                None,
                "{document}"
            );
        }
        for document in [
            json!({ "schemaVersion": 1, "installedAtMs": null }),
            json!({ "schemaVersion": 1, "installedAtMs": "domani" }),
            json!({ "schemaVersion": 1, "installedAtMs": -5 }),
            json!({ "schemaVersion": 1, "installedAtMs": 1.5 }),
        ] {
            assert_eq!(
                Settings::parse(document.to_string().as_bytes()).installed_at_ms,
                None,
                "{document}"
            );
        }
        // Una versione nota diversa da quella in esecuzione: la pagina non è
        // ancora stata vista.
        let settings = Settings::parse(
            br#"{"schemaVersion":1,"knownVersion":"999.0.0","installedVersion":"0.1.0","installedAtMs":42}"#,
        );
        assert_eq!(settings.known_version.as_deref(), Some("999.0.0"));
        assert_eq!(settings.installed_version.as_deref(), Some("0.1.0"));
        assert_eq!(settings.installed_at_ms, Some(42));
        assert!(settings.whats_new_pending(crate::VERSION));
        assert!(SettingsView::of(&settings).whats_new_unseen);
        // Quella in esecuzione: vista.
        let seen = Settings::parse(
            format!(
                r#"{{"schemaVersion":1,"knownVersion":"{0}"}}"#,
                crate::VERSION
            )
            .as_bytes(),
        );
        assert!(!seen.whats_new_pending(crate::VERSION));
        assert!(!SettingsView::of(&seen).whats_new_unseen);
    }

    #[test]
    fn the_known_version_is_written_at_the_first_launch_and_a_new_one_is_announced_once() {
        // La versione nuova è quella in esecuzione: è con lei che la vista
        // dice se la pagina aspetta di essere vista.
        const FIRST: &str = "0.0.1";
        const NEXT: &str = crate::VERSION;
        const DAY: u64 = 86_400_000;
        let directory = scratch();
        let path = directory.join(FILE);

        // La prima esecuzione in assoluto scrive la versione e quando è stata
        // avviata, senza nulla da annunciare.
        let store = Store::load(path.clone());
        assert_eq!(
            decision(store.observe_version(FIRST, 10 * DAY)),
            Observed::FirstRun
        );
        let written = Store::load(path.clone()).current();
        assert_eq!(written.known_version.as_deref(), Some(FIRST));
        assert_eq!(written.installed_version.as_deref(), Some(FIRST));
        assert_eq!(written.installed_at_ms, Some(10 * DAY));
        // Nel documento, con i nomi del file e dopo le altre preferenze.
        let document = std::fs::read_to_string(&path).expect("documento");
        assert!(
            document.contains(r#""onboarding": "pending""#),
            "{document}"
        );
        assert!(
            document.contains(&format!(r#""knownVersion": "{FIRST}""#)),
            "{document}"
        );
        assert!(
            document.contains(&format!(r#""installedVersion": "{FIRST}""#)),
            "{document}"
        );
        assert!(
            document.contains(r#""installedAtMs": 864000000"#),
            "{document}"
        );
        assert!(!store.current().whats_new_pending(FIRST));
        // Le altre preferenze restano intatte.
        assert_eq!(store.current().language, written.language);

        // Un avvio della stessa versione non scrive nulla: la data resta quella
        // della prima volta.
        std::fs::write(&path, "rovinato").expect("documento rovinato");
        assert_eq!(
            decision(store.observe_version(FIRST, 11 * DAY)),
            Observed::Current
        );
        assert_eq!(store.current().installed_at_ms, Some(10 * DAY));
        assert_eq!(std::fs::read_to_string(&path).expect("intatto"), "rovinato");

        // Aggiornamento: la prima esecuzione della versione nuova scrive la sua
        // installazione, lascia nota quella precedente — così la pagina conta
        // da lì e porta il puntino — e ha da annunciare.
        assert_eq!(
            decision(store.observe_version(NEXT, 20 * DAY)),
            Observed::Updated
        );
        let updated = store.current();
        assert_eq!(updated.known_version.as_deref(), Some(FIRST));
        assert_eq!(updated.installed_version.as_deref(), Some(NEXT));
        assert_eq!(updated.installed_at_ms, Some(20 * DAY));
        assert!(updated.whats_new_pending(NEXT));
        assert!(store.view().whats_new_unseen);
        assert_eq!(Store::load(path.clone()).current(), updated);

        // Il secondo avvio della stessa versione non scrive nulla e non ha da
        // annunciare: una volta per versione.
        std::fs::write(&path, "rovinato di nuovo").expect("documento rovinato");
        assert_eq!(
            decision(store.observe_version(NEXT, 21 * DAY)),
            Observed::Current
        );
        assert_eq!(store.current(), updated);
        assert_eq!(
            std::fs::read_to_string(&path).expect("intatto"),
            "rovinato di nuovo"
        );
        assert!(!Observed::FirstRun.announce());
        assert!(!Observed::Current.announce());
        assert!(Observed::Updated.announce());

        // Aperta la pagina, la versione nuova diventa quella nota: il puntino
        // sparisce; la data dell'installazione resta. Una seconda apertura non
        // ha nulla da scrivere.
        let view = store
            .set_known_version(NEXT)
            .expect("scrittura")
            .expect("vista");
        assert!(!view.whats_new_unseen);
        assert!(!store.current().whats_new_pending(NEXT));
        assert_eq!(store.current().installed_at_ms, Some(20 * DAY));
        assert_eq!(store.set_known_version(NEXT).expect("scrittura"), None);
        assert_eq!(
            Store::load(path.clone()).current().known_version.as_deref(),
            Some(NEXT)
        );
        assert_eq!(
            decision(store.observe_version(NEXT, 22 * DAY)),
            Observed::Current
        );

        // Riportata indietro: è la prima esecuzione di una versione diversa da
        // quella nota, e si annuncia anche questa.
        assert_eq!(
            decision(store.observe_version(FIRST, 30 * DAY)),
            Observed::Updated
        );
        assert!(store.current().whats_new_pending(FIRST));

        // Un documento scritto da una versione che conosceva `knownVersion`
        // ma non l'installazione: la versione è nota, l'installazione si
        // scrive senza annunciare.
        let mut partial = updated.clone();
        partial.installed_version = None;
        partial.installed_at_ms = None;
        partial.known_version = Some(FIRST.to_owned());
        partial.save(&path).expect("documento parziale");
        let store = Store::load(path.clone());
        assert_eq!(
            decision(store.observe_version(FIRST, 40 * DAY)),
            Observed::Current
        );
        assert_eq!(store.current().installed_at_ms, Some(40 * DAY));
        assert_eq!(store.current().known_version.as_deref(), Some(FIRST));

        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn a_version_that_cannot_be_written_does_not_change_the_preferences() {
        // Il documento non si può scrivere — la cartella è un file —: la
        // decisione dell'avvio vale lo stesso, ma le preferenze restano quelle.
        let directory = scratch();
        let blocked = directory.join("config");
        std::fs::write(&blocked, b"non una cartella").expect("file al posto della cartella");
        let store = Store::load(blocked.join(FILE));
        let (observed, saved) = store.observe_version("1.0.0", 1);
        assert_eq!(observed, Observed::FirstRun);
        assert!(saved.is_err());
        assert_eq!(store.current(), Settings::default());
        assert!(store.set_known_version("1.0.0").is_err());
        assert_eq!(store.current(), Settings::default());
        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn onboarding_is_pending_until_it_is_done_and_a_missing_value_is_pending() {
        // Un documento che non lo dice — di una versione che non lo conosceva
        // — lascia il benvenuto in attesa: si mostra alla prima esecuzione.
        for document in [
            json!({ "schemaVersion": 1 }),
            json!({ "schemaVersion": 1, "onboarding": null }),
            json!({ "schemaVersion": 1, "onboarding": "skipped" }),
            json!({ "schemaVersion": 1, "onboarding": true }),
            json!({ "schemaVersion": 1, "onboarding": "DONE" }),
        ] {
            let settings = Settings::parse(document.to_string().as_bytes());
            assert_eq!(settings.onboarding, Onboarding::Pending, "{document}");
        }
        assert_eq!(
            Settings::parse(br#"{"schemaVersion":1,"onboarding":"done"}"#).onboarding,
            Onboarding::Done
        );
        assert_eq!(
            Settings::parse(br#"{"schemaVersion":1,"onboarding":"pending"}"#).onboarding,
            Onboarding::Pending
        );

        // Lo stato si scrive e si rilegge dal documento, ed è l'unica via.
        let directory = scratch();
        let path = directory.join(FILE);
        let store = Store::load(path.clone());
        assert_eq!(store.view().onboarding, Onboarding::Pending);
        let view = store.set_onboarding(Onboarding::Done).expect("scrittura");
        assert_eq!(view.onboarding, Onboarding::Done);
        assert_eq!(
            std::fs::read_to_string(&path).expect("documento"),
            "{\n  \"schemaVersion\": 1,\n  \"language\": \"en\",\n  \"appearance\": \"system\",\n  \
             \"notifications\": {\n    \"agentWontStart\": true,\n    \"daemonStopped\": true\n  },\n  \
             \"onboarding\": \"done\",\n  \"updates\": {\n    \"channel\": \"stable\",\n    \"autoDownload\": true\n  }\n}\n"
        );
        assert_eq!(
            Store::load(path.clone()).view().onboarding,
            Onboarding::Done
        );
        // Rimetterlo in attesa, per «Show the welcome again».
        let view = store
            .set_onboarding(Onboarding::Pending)
            .expect("scrittura");
        assert_eq!(view.onboarding, Onboarding::Pending);
        assert_eq!(Store::load(path).view().onboarding, Onboarding::Pending);
        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn a_missing_or_ruined_file_gives_the_initial_values() {
        for document in [
            "",
            "   ",
            "not json at all",
            "{",
            "[]",
            "\"it\"",
            "null",
            "42",
        ] {
            assert_eq!(
                Settings::parse(document.as_bytes()),
                Settings::default(),
                "{document:?}"
            );
        }
        // Un documento di un altro schema non si interpreta, nemmeno nei
        // campi che porterebbero il nome giusto.
        for document in [
            json!({ "schemaVersion": 2, "language": "it" }),
            json!({ "schemaVersion": 0 }),
            json!({ "language": "it", "appearance": "dark" }),
        ] {
            assert_eq!(
                Settings::parse(document.to_string().as_bytes()),
                Settings::default(),
                "{document}"
            );
        }
    }

    #[test]
    fn missing_and_invalid_fields_take_their_initial_values_and_unknown_ones_are_ignored() {
        assert_eq!(
            Settings::parse(br#"{"schemaVersion":1}"#),
            Settings::default()
        );
        // Un valore non compreso vale come assente, per quel campo soltanto.
        let partial = Settings::parse(
            br#"{"schemaVersion":1,"language":"fr","appearance":true,"notifications":"on","theme":"dark"}"#,
        );
        assert_eq!(partial, Settings::default());
        let partial = Settings::parse(
            br#"{"schemaVersion":1,"language":"it","appearance":"light","notifications":{"daemonStopped":false,"agentWontStart":"yes"},"futureField":{"a":1}}"#,
        );
        assert_eq!(partial.language, Language::It);
        assert_eq!(partial.appearance, Appearance::Light);
        assert!(
            partial.notifications.agent_wont_start,
            "il campo non booleano resta acceso"
        );
        assert!(!partial.notifications.daemon_stopped);
        // Le notifiche si leggono anche come oggetto vuoto o con campi in meno.
        let none = Settings::parse(br#"{"schemaVersion":1,"notifications":{}}"#);
        assert_eq!(none, Settings::default());
        let absent = Settings::parse(br#"{"schemaVersion":1,"notifications":null}"#);
        assert_eq!(absent, Settings::default());
        // DA7d: gli aggiornamenti si leggono allo stesso modo — un canale che
        // non c'è e un campo non booleano valgono i valori iniziali, per quel
        // campo soltanto — e ciò che i controlli ricordano è testo o un istante.
        let updates = Settings::parse(
            br#"{"schemaVersion":1,"updates":{"channel":"beta","autoDownload":false},"lastUpdateCheck":42,"pendingUpdate":"1.2.0","announcedUpdate":"1.2.0","hookVersion":"0.1.0"}"#,
        );
        assert_eq!(updates.updates.channel, Channel::Beta);
        assert!(!updates.updates.auto_download);
        assert_eq!(updates.last_update_check, Some(42));
        assert_eq!(updates.pending_update.as_deref(), Some("1.2.0"));
        assert_eq!(updates.announced_update.as_deref(), Some("1.2.0"));
        assert_eq!(updates.hook_version.as_deref(), Some("0.1.0"));
        let initial = UpdatePreferences {
            channel: Channel::Stable,
            auto_download: true,
        };
        for document in [
            json!({ "schemaVersion": 1, "updates": { "channel": "nightly", "autoDownload": "yes", "future": 1 } }),
            json!({ "schemaVersion": 1, "updates": "on" }),
            json!({ "schemaVersion": 1, "updates": null }),
            json!({ "schemaVersion": 1, "updates": {} }),
            json!({ "schemaVersion": 1, "updates": { "channel": "Beta" } }),
        ] {
            let settings = Settings::parse(document.to_string().as_bytes());
            assert_eq!(settings.updates, initial, "{document}");
        }
        // Un campo che manca lascia il valore iniziale, gli altri si leggono.
        let beta = Settings::parse(br#"{"schemaVersion":1,"updates":{"channel":"beta"}}"#);
        assert_eq!(
            beta.updates,
            UpdatePreferences {
                channel: Channel::Beta,
                auto_download: true,
            }
        );
        let manual = Settings::parse(br#"{"schemaVersion":1,"updates":{"autoDownload":false}}"#);
        assert_eq!(
            manual.updates,
            UpdatePreferences {
                channel: Channel::Stable,
                auto_download: false,
            }
        );
        for document in [
            json!({ "schemaVersion": 1, "lastUpdateCheck": "ieri" }),
            json!({ "schemaVersion": 1, "lastUpdateCheck": -1 }),
            json!({ "schemaVersion": 1, "lastUpdateCheck": 1.5 }),
            json!({ "schemaVersion": 1, "pendingUpdate": "  " }),
            json!({ "schemaVersion": 1, "announcedUpdate": 3 }),
            json!({ "schemaVersion": 1, "hookVersion": [] }),
        ] {
            let settings = Settings::parse(document.to_string().as_bytes());
            assert_eq!(settings.last_update_check, None, "{document}");
            assert_eq!(settings.pending_update, None, "{document}");
            assert_eq!(settings.announced_update, None, "{document}");
            assert_eq!(settings.hook_version, None, "{document}");
        }
    }

    #[test]
    fn a_written_document_reads_back_as_it_was_written() {
        let directory = scratch();
        let path = directory.join(FILE);
        let settings = italian();
        settings.save(&path).expect("scrittura");
        assert_eq!(Settings::load(&path), settings);
        assert_eq!(
            std::fs::read_to_string(&path).expect("documento"),
            "{\n  \"schemaVersion\": 1,\n  \"language\": \"it\",\n  \"appearance\": \"dark\",\n  \
             \"notifications\": {\n    \"agentWontStart\": false,\n    \"daemonStopped\": true\n  },\n  \
             \"onboarding\": \"pending\",\n  \"updates\": {\n    \"channel\": \"stable\",\n    \"autoDownload\": true\n  }\n}\n"
        );
        // Soltanto il documento resta nella cartella: nessun temporaneo.
        let mut names: Vec<String> = std::fs::read_dir(&directory)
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
        assert_eq!(names, [FILE]);
        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn a_missing_file_is_the_initial_values_and_the_store_keeps_the_last_ones() {
        let directory = scratch();
        let path = directory.join(FILE);
        assert_eq!(Settings::load(&path), Settings::default());
        let store = Store::load(path.clone());
        assert_eq!(store.path(), path);
        assert_eq!(store.current(), Settings::default());

        let settings = italian();
        settings.save(store.path()).expect("scrittura");
        let view = store.replace(settings.clone());
        assert_eq!(view.language, Language::It);
        assert_eq!(view.appearance, Appearance::Dark);
        assert_eq!(view.effective_language, "it");
        assert_eq!(view.system_languages, system_languages());
        assert_eq!(store.current(), settings);
        // Riaperto, il documento è quello scritto.
        assert_eq!(Store::load(path).current(), settings);
        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn the_save_creates_the_folder_and_replaces_the_previous_document() {
        let directory = scratch().join("config");
        let path = directory.join(FILE);
        Settings::default()
            .save(&path)
            .expect("la cartella manca e viene creata");
        assert_eq!(Settings::load(&path), Settings::default());
        // Un file rovinato viene sostituito, non protetto.
        std::fs::write(&path, b"{ rovinato").expect("file rovinato");
        assert_eq!(Settings::load(&path), Settings::default());
        italian().save(&path).expect("sostituzione");
        assert_eq!(Settings::load(&path), italian());
        // Un temporaneo lasciato da una corsa precedente non ferma la scrittura.
        let stale = directory.join(format!(".{FILE}.{}.0.tmp", std::process::id()));
        std::fs::write(&stale, b"vecchio").expect("temporaneo vecchio");
        Settings::default()
            .save(&path)
            .expect("scrittura oltre il temporaneo");
        assert_eq!(Settings::load(&path), Settings::default());
        std::fs::remove_dir_all(directory.parent().expect("cartella di prova")).ok();
    }

    #[test]
    fn what_the_update_checks_remember_is_written_only_by_its_own_commands() {
        const DAY: u64 = 86_400_000;
        let directory = scratch();
        let path = directory.join(FILE);
        let store = Store::load(path.clone());
        let initial = UpdatePreferences {
            channel: Channel::Stable,
            auto_download: true,
        };

        // Un controllo riuscito senza aggiornamenti: la data si scrive.
        let view = store
            .record_update(Some(10 * DAY), None)
            .expect("scrittura")
            .expect("cambiato");
        assert_eq!(view.updates, initial);
        let written = Store::load(path.clone()).current();
        assert_eq!(written.last_update_check, Some(10 * DAY));
        assert_eq!(written.pending_update, None);
        // L'istante sta nel documento dopo le preferenze, col suo nome.
        let document = std::fs::read_to_string(&path).expect("documento");
        assert!(
            document.contains(r#""lastUpdateCheck": 864000000"#),
            "{document}"
        );
        assert!(document.contains(r#""autoDownload": true"#), "{document}");

        // Un aggiornamento trovato e non installato: la versione si ricorda,
        // senza toccare la data.
        store
            .record_update(None, Some("1.2.0"))
            .expect("scrittura")
            .expect("cambiato");
        let found = store.current();
        assert_eq!(found.last_update_check, Some(10 * DAY));
        assert_eq!(found.pending_update.as_deref(), Some("1.2.0"));
        // Ripeterlo non è un cambiamento: nulla si scrive.
        std::fs::write(&path, "rovinato").expect("documento rovinato");
        assert_eq!(
            store.record_update(None, Some("1.2.0")).expect("scrittura"),
            None
        );
        assert_eq!(std::fs::read_to_string(&path).expect("intatto"), "rovinato");

        // Il pacchetto pronto viene annunciato una volta per versione.
        let announced = store
            .set_announced_update(Some("1.2.0"))
            .expect("scrittura")
            .expect("cambiato");
        assert_eq!(announced.updates, initial);
        assert_eq!(store.current().announced_update.as_deref(), Some("1.2.0"));
        assert_eq!(
            store
                .set_announced_update(Some("1.2.0"))
                .expect("scrittura"),
            None
        );
        assert_eq!(
            Store::load(path.clone())
                .current()
                .announced_update
                .as_deref(),
            Some("1.2.0")
        );

        // Il controllo che non trova più nulla fa dimenticare sia l'aggiornamento
        // sia l'annuncio; la data è quella nuova.
        store
            .record_update(Some(11 * DAY), None)
            .expect("scrittura")
            .expect("cambiato");
        let current = store.current();
        assert_eq!(current.last_update_check, Some(11 * DAY));
        assert_eq!(current.pending_update, None);
        assert_eq!(current.announced_update, None);
        // L'annuncio si può dimenticare da sé.
        store
            .record_update(Some(12 * DAY), Some("1.3.0"))
            .expect("scrittura");
        store
            .set_announced_update(Some("1.3.0"))
            .expect("scrittura")
            .expect("cambiato");
        store
            .set_announced_update(None)
            .expect("scrittura")
            .expect("cambiato");
        assert_eq!(store.current().announced_update, None);
        assert_eq!(store.current().pending_update.as_deref(), Some("1.3.0"));

        // La copia dell'hook è di una versione: cambiare le preferenze non la
        // tocca, e cambiare versione la riscrive.
        store
            .set_hook_version("0.1.0")
            .expect("scrittura")
            .expect("cambiato");
        assert_eq!(store.current().hook_version.as_deref(), Some("0.1.0"));
        assert_eq!(store.set_hook_version("0.1.0").expect("scrittura"), None);
        let patch = SettingsPatch {
            language: Language::It,
            appearance: Appearance::Light,
            notifications: NotificationPreferences::default(),
            updates: UpdatePreferences {
                channel: Channel::Beta,
                auto_download: false,
            },
        };
        let changed = patch.into_settings(&store.current());
        assert_eq!(changed.updates.channel, Channel::Beta);
        assert!(!changed.updates.auto_download);
        assert_eq!(changed.hook_version.as_deref(), Some("0.1.0"));
        assert_eq!(changed.pending_update.as_deref(), Some("1.3.0"));
        assert_eq!(changed.last_update_check, Some(12 * DAY));

        // Un documento che non si può scrivere non cambia le preferenze.
        let blocked = directory.join("config");
        std::fs::write(&blocked, b"non una cartella").expect("file al posto della cartella");
        let blocked = Store::load(blocked.join(FILE));
        assert!(blocked.record_update(Some(1), Some("9.9.9")).is_err());
        assert!(blocked.set_announced_update(Some("9.9.9")).is_err());
        assert!(blocked.set_hook_version("9.9.9").is_err());
        assert_eq!(blocked.current(), Settings::default());

        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn the_effective_language_is_the_chosen_one_or_the_first_installed_of_the_system() {
        assert_eq!(INSTALLED, ["en", "it"]);
        assert_eq!(effective_language(Language::En, &[]), "en");
        assert_eq!(effective_language(Language::It, &["fr".to_owned()]), "it");
        // Di sistema: la prima preferita che è inclusa, altrimenti l'inglese.
        assert_eq!(effective_language(Language::System, &[]), DEFAULT_LANGUAGE);
        assert_eq!(
            effective_language(Language::System, &["fr".to_owned(), "de".to_owned()]),
            "en"
        );
        assert_eq!(
            effective_language(
                Language::System,
                &["fr".to_owned(), "it".to_owned(), "en".to_owned()]
            ),
            "it"
        );
        // Le preferenze del sistema arrivano già in minuscolo: un codice maiuscolo
        // non è delle incluse e non si corregge qui.
        assert_eq!(
            effective_language(Language::System, &["zh".to_owned(), "EN".to_owned()]),
            "en"
        );
    }

    #[test]
    fn the_primary_subtag_is_lowercase_and_posix_is_not_a_language() {
        assert_eq!(primary_subtag("it_IT.UTF-8").as_deref(), Some("it"));
        assert_eq!(primary_subtag("it-IT").as_deref(), Some("it"));
        assert_eq!(primary_subtag("zh-Hans-CN").as_deref(), Some("zh"));
        assert_eq!(primary_subtag(" IT ").as_deref(), Some("it"));
        assert_eq!(primary_subtag("en_GB@euro").as_deref(), Some("en"));
        for posix in ["", "C", "C.UTF-8", "POSIX", "c.utf8"] {
            assert_eq!(primary_subtag(posix), None, "{posix:?}");
        }
    }

    #[test]
    fn the_system_languages_are_normalised_tags() {
        // Le preferenze vere del sistema su cui si prova, già ridotte: nessuna
        // è mai vuota, maiuscola o la localizzazione di POSIX.
        for tag in system_languages() {
            assert!(!tag.is_empty());
            assert!(
                tag.chars().all(|character| character.is_ascii_lowercase()),
                "{tag}"
            );
            assert_ne!(tag, "c");
        }
    }
}
