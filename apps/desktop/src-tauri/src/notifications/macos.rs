//! Il permesso delle notifiche dal centro notifiche di Apple (DA7e): lo stato
//! vero, letto con `getNotificationSettings`, e la vera domanda,
//! `requestAuthorizationWithOptions`, una volta sola — dopo la prima risposta
//! il sistema risponde subito con lo stato remembered.
//!
//! Le due API chiamano il loro completion handler su un thread loro: qui lo si
//! attende su un canale, dai comandi che girano su un thread di lavoro. La
//! lettura ha una scadenza — non aspetta l'utente —; la domanda no, perché
//! aspetta la risposta dell'utente alla finestra di sistema, che può tardare,
//! e chi la chiude senza rispondere deve trovare lo stato vero. Il centro
//! notifiche esiste soltanto per un'applicazione in pacchetto: fuori, chi lo
//! chiede va incontro a un'eccezione di Objective-C, quindi
//! [`super::bundled`] lo custodisce e le prove non lo chiamano mai.

use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::Duration;

use objc2::runtime::Bool;
use objc2_foundation::NSError;
use objc2_user_notifications::{
    UNAuthorizationOptions, UNNotificationSettings, UNUserNotificationCenter,
};

use super::Permission;

/// Quanto attendere la risposta a una lettura, che non aspetta l'utente.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

const SILENT: &str = "UNUserNotificationCenter: nessuna risposta dal centro notifiche";

/// Lo stato del permesso, dal centro notifiche.
pub(super) fn read() -> Result<Permission, String> {
    let (send, receive) = mpsc::channel();
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let handler = block2::RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
        // SAFETY: il centro notifiche passa un oggetto vivo per tutta la
        // durata della chiamata, e qui se ne legge soltanto un intero.
        let status = unsafe { settings.as_ref() }.authorizationStatus();
        let _ = send.send(status.0);
    });
    center.getNotificationSettingsWithCompletionHandler(&handler);
    let status = receive
        .recv_timeout(READ_TIMEOUT)
        .map_err(|_| SILENT.to_owned())?;
    super::permission_of(status)
        .ok_or_else(|| format!("UNUserNotificationCenter: stato {status} non riconosciuto"))
}

/// La domanda di sistema, e lo stato che ne segue.
pub(super) fn request() -> Result<Permission, String> {
    let (send, receive) = mpsc::channel();
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let handler = block2::RcBlock::new(move |granted: Bool, error: *mut NSError| {
        // SAFETY: il centro notifiche passa l'errore — se c'è — vivo per
        // tutta la durata della chiamata, e ne si copia subito il testo.
        let outcome = if error.is_null() {
            Ok(if granted.as_bool() {
                Permission::Authorized
            } else {
                Permission::Denied
            })
        } else {
            Err(unsafe { &*error }.localizedDescription().to_string())
        };
        let _ = send.send(outcome);
    });
    center.requestAuthorizationWithOptions_completionHandler(
        UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
        &handler,
    );
    // La domanda aspetta la risposta dell'utente: senza scadenza.
    receive.recv().map_err(|_| SILENT.to_owned())?
}
