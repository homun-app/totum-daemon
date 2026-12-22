//! Le notifiche di sistema (DA3): solo ciò che riguarda il computer — le
//! richieste degli agenti restano sul telefono — decise nel processo Rust a
//! partire dai cambi di stato che già osserva.
//!
//! Le notifiche del daemon sono funzioni pure del cambiamento:
//!
//! - **un telefono aspetta la conferma** del pairing, se la finestra `pairing`
//!   non ha il focus ([`on_pairing_change`]): sempre accesa, perché il pairing
//!   ha bisogno dell'utente davanti;
//! - **un agente non riparte**: alla terza caduta di fila, una volta per serie
//!   ([`on_daemon_change`]);
//! - **il daemon si è fermato da solo**: al passaggio da `running` a `stopped`
//!   che non passa da «Stop daemon» o «Restart» dell'applicazione, perché
//!   quelli pubblicano la fase transitiva `stopping` prima.
//!
//! Da DA4 le ultime due seguono le preferenze dell'applicazione: le funzioni
//! pure ricevono [`NotificationPreferences`] e non producono le notifiche
//! spente. Nessuna notifica per «sessions waiting». I testi vengono dai file
//! di lingua, nella lingua in uso, come ogni testo visibile, e il permesso si
//! chiede la prima volta che serve una notifica: su macOS è il sistema a
//! mostrarlo alla prima consegna.
//!
//! Da DA5 il primo avvio ha una riga per il permesso, con «Allow…» che lo
//! chiede ([`permission`], [`request_permission`]). Sui sistemi desktop il
//! plugin risponde «concesso» — un'applicazione desktop non ha un permesso da
//! chiedere, dice la sua documentazione —, che è quello che Linux e Windows
//! mostrano. Da DA7e, su macOS in pacchetto, lo stato è quello vero del centro
//! notifiche di Apple ([`macos`]): il plugin lo riporta sempre concesso, lì,
//! mentre il sistema chiede alla prima consegna e l'utente può spegnere le
//! notifiche da Impostazioni di Sistema. «Allow…» è la vera domanda, una volta
//! sola; con il permesso negato è il sistema a scartare le notifiche del
//! plugin, e ora l'applicazione lo sa e lo dice. Fuori da un pacchetto non si
//! può chiedere — il centro notifiche esige un'applicazione — ed è
//! «disponibile nell'app installata».
//!
//! Da DA7c c'è anche «Totum <v> is installed»: la prima esecuzione di una
//! versione nuova, una volta per versione, la annuncia — soltanto se la
//! versione ha le note da mostrare — e un clic apre la pagina «What's new».
//!
//! Da DA7d c'è «Update ready»: un pacchetto scaricato e verificato si installa
//! al riavvio, e la notifica lo dice una volta per versione, finché resta da
//! installare; un clic apre le impostazioni sugli aggiornamenti. DA3 non la
//! prevedeva perché i dati non c'erano.

#[cfg(target_os = "macos")]
mod macos;

use serde::Serialize;
use tauri::{AppHandle, Runtime};
use tauri_plugin_notification::NotificationExt;

use crate::daemon::DaemonView;
use crate::i18n::{self, Labels};
use crate::pairing::PairingView;
use crate::pairing::grouped;
use crate::settings::NotificationPreferences;

/// Dai fallimenti consecutivi in poi un agente «non riparte».
pub const STUCK_FAILURES: u64 = 3;

/// Il permesso delle notifiche: gli stati di `UNAuthorizationStatus` (DA7e),
/// che sono anche quelli in cui entra la risposta del plugin sugli altri
/// sistemi.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Permission {
    /// Da chiedere: il sistema non ha ancora una risposta dell'utente.
    NotDetermined,
    /// Negato: l'utente le ha spente nelle impostazioni di sistema.
    Denied,
    /// Concesso: le notifiche si possono mostrare.
    Authorized,
    /// Qui non si può sapere né chiedere: fuori da un pacchetto `.app`, su
    /// macOS. L'interfaccia lo mostra come «Available in the installed app».
    /// Sugli altri sistemi non si produce: la forma sul filo è la stessa
    /// dovunque.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Unavailable,
}

impl From<tauri::plugin::PermissionState> for Permission {
    fn from(state: tauri::plugin::PermissionState) -> Self {
        match state {
            tauri::plugin::PermissionState::Granted => Self::Authorized,
            tauri::plugin::PermissionState::Denied => Self::Denied,
            // «PromptWithRationale» è di Android: qui è una domanda da fare.
            tauri::plugin::PermissionState::Prompt
            | tauri::plugin::PermissionState::PromptWithRationale => Self::NotDetermined,
        }
    }
}

/// Lo stato di `UNAuthorizationStatus`, dall'intero dell'SDK. `Provisional`
/// vale come autorizzato — le notifiche arrivano senza suono né schermata, ma
/// arrivano —; `Ephemeral` è delle App Clip e qui non esiste. Lo chiama il
/// centro notifiche su macOS e le prove su ogni sistema.
#[cfg(any(target_os = "macos", test))]
pub fn permission_of(status: isize) -> Option<Permission> {
    match status {
        0 => Some(Permission::NotDetermined),
        1 => Some(Permission::Denied),
        2 | 3 => Some(Permission::Authorized),
        _ => None,
    }
}

/// Su macOS, in pacchetto, il permesso è del centro notifiche di Apple. Fuori
/// — `pnpm tauri dev`, un eseguibile di `cargo` — non c'è un'applicazione a
/// cui chiederlo: lo stato è «non disponibile», perché la risposta del plugin,
/// «concesso», sarebbe una menzogna (AD-055).
#[cfg(target_os = "macos")]
fn bundled() -> bool {
    std::env::current_exe().is_ok_and(|executable| crate::autostart::bundle::in_bundle(&executable))
}

/// Il permesso delle notifiche: quello vero su macOS in pacchetto (DA7e),
/// «non disponibile» su macOS fuori dal pacchetto, come lo riporta il plugin
/// sugli altri sistemi, dove è quello vero.
pub fn permission<R: Runtime>(app: &AppHandle<R>) -> Result<Permission, String> {
    #[cfg(target_os = "macos")]
    {
        // Il plugin non si interroga: su macOS risponde sempre «concesso».
        let _ = app;
        if bundled() {
            return macos::read();
        }
        Ok(Permission::Unavailable)
    }
    #[cfg(not(target_os = "macos"))]
    {
        app.notification()
            .permission_state()
            .map(Permission::from)
            .map_err(|error| error.to_string())
    }
}

/// Chiede il permesso delle notifiche e riporta lo stato che ne segue: la vera
/// domanda di sistema su macOS in pacchetto (DA7e), quella del plugin sugli
/// altri sistemi. Su macOS fuori dal pacchetto non c'è nulla da chiedere.
pub fn request_permission<R: Runtime>(app: &AppHandle<R>) -> Result<Permission, String> {
    #[cfg(target_os = "macos")]
    {
        let _ = app;
        if bundled() {
            return macos::request();
        }
        Ok(Permission::Unavailable)
    }
    #[cfg(not(target_os = "macos"))]
    {
        app.notification()
            .request_permission()
            .map(Permission::from)
            .map_err(|error| error.to_string())
    }
}

/// Il pannello delle notifiche di Impostazioni di Sistema, su macOS 13 e
/// successivi.
#[cfg(target_os = "macos")]
const NOTIFICATIONS_PANE: &str =
    "x-apple.systempreferences:com.apple.Notifications-Settings.extension";

/// «Open System Settings» (DA7e): apre il pannello delle notifiche con `open`,
/// come «Show in Finder» apre il Finder. Su macOS soltanto; altrove non c'è
/// nulla da aprire e non accade nulla.
pub fn open_system_settings() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let opened = std::process::Command::new("open")
            .arg(NOTIFICATIONS_PANE)
            .status();
        match opened {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(format!(
                "open: {}",
                status
                    .code()
                    .map_or("signal".to_owned(), |code| code.to_string())
            )),
            Err(error) => Err(crate::io_detail(&error)),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(())
    }
}

/// Una notifica di DA3: i dati, senza testo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// Il daemon è passato da in esecuzione a fermo senza che l'applicazione
    /// lo abbia chiesto.
    DaemonStopped,
    /// Un agente ha raggiunto [`STUCK_FAILURES`] cadute di fila.
    AgentWontStart { adapter: String, failures: u64 },
    /// Un telefono aspetta la conferma locale del pairing.
    PhoneWaiting { name: String, code: String },
    /// Una versione nuova è stata installata (DA7c): la pagina «What's new»
    /// ha qualcosa da mostrarle.
    Installed { version: String },
    /// Un aggiornamento è scaricato e verificato (DA7d): si installa al
    /// riavvio dell'applicazione. La decide il processo degli aggiornamenti,
    /// non un cambiamento del daemon.
    UpdateReady { version: String },
}

/// Le notifiche che nascono da un cambiamento della vista del daemon, meno
/// quelle che le preferenze tengono spente.
pub fn on_daemon_change(
    previous: &DaemonView,
    next: &DaemonView,
    preferences: &NotificationPreferences,
) -> Vec<Notice> {
    let mut notices = Vec::new();
    // «Stop daemon» e «Restart» passano da `stopping`: un daemon che si ferma
    // da solo passa direttamente da `running` a `stopped`.
    if preferences.daemon_stopped
        && matches!(previous, DaemonView::Running { .. })
        && *next == DaemonView::Stopped
    {
        notices.push(Notice::DaemonStopped);
    }
    if !preferences.agent_wont_start {
        return notices;
    }
    if let (
        DaemonView::Running {
            hub: Some(before), ..
        },
        DaemonView::Running {
            hub: Some(after), ..
        },
    ) = (previous, next)
    {
        for adapter in &after.adapters {
            // Un adapter che compare per la prima volta non ha una serie
            // precedente: vale zero.
            let was = before
                .adapters
                .iter()
                .find(|earlier| earlier.name == adapter.name)
                .map_or(0, |earlier| earlier.consecutive_failures);
            // Si annuncia quando la serie raggiunge la soglia, non a ogni
            // caduta successiva: `was` sta sotto, il valore nuovo non più.
            if was < STUCK_FAILURES && adapter.consecutive_failures >= STUCK_FAILURES {
                notices.push(Notice::AgentWontStart {
                    adapter: adapter.name.clone(),
                    failures: adapter.consecutive_failures,
                });
            }
        }
    }
    notices
}

/// La notifica che nasce da un cambiamento della finestra di pairing.
/// `window_focused` dice se la finestra `pairing` ha il focus: chi la sta
/// guardando non ha bisogno di essere avvisato.
pub fn on_pairing_change(
    previous: &PairingView,
    next: &PairingView,
    window_focused: bool,
) -> Option<Notice> {
    if window_focused {
        return None;
    }
    match (previous, next) {
        // La conferma è già stata annunciata: il rapporto ripetuto non è un
        // cambiamento.
        (PairingView::AwaitingConfirmation { .. }, _) => None,
        (_, PairingView::AwaitingConfirmation { pending, .. }) => Some(Notice::PhoneWaiting {
            name: pending.name.clone(),
            code: grouped(&pending.code),
        }),
        _ => None,
    }
}

/// I testi della notifica, nella lingua dell'interfaccia.
fn texts(labels: &Labels, notice: &Notice) -> (String, String) {
    let texts = &labels.notifications;
    match notice {
        Notice::DaemonStopped => (
            texts.daemon_stopped.title.clone(),
            texts.daemon_stopped.body.clone(),
        ),
        Notice::AgentWontStart { adapter, failures } => (
            i18n::interpolate(&texts.agent_wont_start.title, &[("agent", adapter)]),
            i18n::interpolate(
                i18n::plural(
                    *failures,
                    &texts.agent_wont_start.body_one,
                    &texts.agent_wont_start.body_other,
                ),
                &[("count", &failures.to_string())],
            ),
        ),
        Notice::PhoneWaiting { name, code } => (
            texts.phone_waiting.title.clone(),
            i18n::interpolate(&texts.phone_waiting.body, &[("name", name), ("code", code)]),
        ),
        Notice::Installed { version } => (
            i18n::interpolate(&texts.installed.title, &[("version", version)]),
            texts.installed.body.clone(),
        ),
        Notice::UpdateReady { version } => (
            i18n::interpolate(&texts.update_ready.title, &[("version", version)]),
            i18n::interpolate(&texts.update_ready.body, &[("version", version)]),
        ),
    }
}

/// Mostra la notifica: i testi nella lingua dell'interfaccia, poi il plugin.
/// Chi non può mostrarla lo dice sullo standard error e l'applicazione tira
/// avanti: una notifica mancata non è un errore da mostrare.
pub fn show<R: Runtime>(app: &AppHandle<R>, notice: &Notice) {
    let labels = match i18n::labels(app) {
        Ok(labels) => labels,
        Err(error) => {
            eprintln!("totum-desktop: testi delle notifiche illeggibili: {error}");
            return;
        }
    };
    let (title, body) = texts(&labels, notice);
    if let Err(error) = app.notification().builder().title(title).body(body).show() {
        eprintln!("totum-desktop: notifica non mostrata: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Notice, Permission, STUCK_FAILURES, on_daemon_change, on_pairing_change, permission_of,
        texts,
    };
    use crate::daemon::{
        AdapterState, AdapterView, ChannelView, DaemonView, ErrorKind, HubState, HubView,
        IdentityView, SessionCountsView, SessionStateCountView,
    };
    use crate::i18n::Labels;
    use crate::pairing::view::{PairingView, PendingView, Poll, Tracker};
    use crate::settings::NotificationPreferences;
    use totum_contract::surface_a::{PairingPending, PairingPhase, PairingStatusReport};

    /// Le preferenze di DA3: tutto acceso.
    const ALL: NotificationPreferences = NotificationPreferences {
        agent_wont_start: true,
        daemon_stopped: true,
    };

    /// Una vista in esecuzione con gli adapter dichiarati e nessuna sessione.
    fn running(adapters: Vec<AdapterView>) -> DaemonView {
        DaemonView::Running {
            hub_version: "0.1.0".to_owned(),
            identity: IdentityView::Present {
                fingerprint: "0011223344556677".to_owned(),
            },
            hub: Some(HubView {
                state: HubState::Running,
                adapters,
                sessions: SessionCountsView {
                    total: 0,
                    ended: 0,
                    by_state: Vec::new(),
                },
            }),
            channel: Some(ChannelView::Listening { port: 7777 }),
            build_id: None,
        }
    }

    fn adapter(name: &str, failures: u64) -> AdapterView {
        AdapterView {
            name: name.to_owned(),
            state: if failures == 0 {
                AdapterState::Ready
            } else {
                AdapterState::Backoff
            },
            generation: 3,
            consecutive_failures: failures,
        }
    }

    /// Gli agenti annunciati, con il conteggio dei loro fallimenti.
    fn stuck(notices: Vec<Notice>) -> Vec<(String, u64)> {
        notices
            .into_iter()
            .filter_map(|notice| match notice {
                Notice::AgentWontStart { adapter, failures } => Some((adapter, failures)),
                Notice::DaemonStopped
                | Notice::PhoneWaiting { .. }
                | Notice::Installed { .. }
                | Notice::UpdateReady { .. } => None,
            })
            .collect()
    }

    #[test]
    fn the_permission_is_reported_in_the_states_of_the_system_center() {
        use tauri::plugin::PermissionState::*;
        // Il plugin, sui sistemi desktop, risponde sempre «concesso»: entra
        // negli stati del centro notifiche, che sono quelli dell'interfaccia.
        for (state, name) in [
            (Granted, "authorized"),
            (Denied, "denied"),
            // È di Android: qui è una domanda da fare.
            (Prompt, "notDetermined"),
            (PromptWithRationale, "notDetermined"),
        ] {
            let json = serde_json::to_value(Permission::from(state)).expect("serializzabile");
            assert_eq!(json, name);
        }
        assert_eq!(
            serde_json::to_value(Permission::Unavailable).expect("serializzabile"),
            "unavailable"
        );
    }

    #[test]
    fn the_states_of_the_system_center_are_four_and_provisional_counts_as_authorized() {
        // `UNAuthorizationStatus`: NotDetermined 0, Denied 1, Authorized 2,
        // Provisional 3, Ephemeral 4.
        assert_eq!(permission_of(0), Some(Permission::NotDetermined));
        assert_eq!(permission_of(1), Some(Permission::Denied));
        assert_eq!(permission_of(2), Some(Permission::Authorized));
        // Provvisorie: arrivano in silenzio, ma arrivano.
        assert_eq!(permission_of(3), Some(Permission::Authorized));
        // `Ephemeral` è delle App Clip, e uno stato sconosciuto non si inventa.
        assert_eq!(permission_of(4), None);
        assert_eq!(permission_of(5), None);
        assert_eq!(permission_of(-1), None);
    }

    #[test]
    fn an_agent_is_announced_once_per_series_when_it_reaches_the_third_fall() {
        assert_eq!(STUCK_FAILURES, 3);
        // Una serie che cresce fino a cinque, si spezza e risale: due annunci,
        // uno per serie, entrambi al passaggio per la terza caduta.
        let series = [0, 1, 2, 3, 4, 5, 3, 2, 1, 2, 3, 4, 0];
        let mut announced = Vec::new();
        for pair in series.windows(2) {
            let (before, after) = (adapter("codex", pair[0]), adapter("codex", pair[1]));
            announced.extend(stuck(on_daemon_change(
                &running(vec![before]),
                &running(vec![after]),
                &ALL,
            )));
        }
        assert_eq!(
            announced,
            [("codex".to_owned(), 3), ("codex".to_owned(), 3)]
        );

        // Se il daemon salta la terza caduta fra due osservazioni, la serie è
        // comunque annunciata, con il valore vero.
        let announced = on_daemon_change(
            &running(vec![adapter("codex", 2)]),
            &running(vec![adapter("codex", 4)]),
            &ALL,
        );
        assert_eq!(stuck(announced), [("codex".to_owned(), 4)]);
        // Sotto la soglia non c'è nessun annuncio, e nemmeno quando la serie
        // scende e resta alta.
        for (before, after) in [(0, 2), (1, 2), (3, 5), (5, 3), (4, 3), (0, 0)] {
            let notices = on_daemon_change(
                &running(vec![adapter("codex", before)]),
                &running(vec![adapter("codex", after)]),
                &ALL,
            );
            assert!(notices.is_empty(), "{before} → {after}: {notices:?}");
        }
    }

    #[test]
    fn the_switched_off_notifications_are_not_produced() {
        let both_off = NotificationPreferences {
            agent_wont_start: false,
            daemon_stopped: false,
        };
        assert!(
            on_daemon_change(
                &running(vec![adapter("codex", 2)]),
                &running(vec![adapter("codex", 3)]),
                &both_off
            )
            .is_empty()
        );
        assert!(on_daemon_change(&running(vec![]), &DaemonView::Stopped, &both_off).is_empty());
        // Ciascuna per conto suo: spenta una, l'altra resta.
        let no_agent = NotificationPreferences {
            agent_wont_start: false,
            daemon_stopped: true,
        };
        assert_eq!(
            on_daemon_change(&running(vec![]), &DaemonView::Stopped, &no_agent),
            [Notice::DaemonStopped]
        );
        assert!(
            on_daemon_change(
                &running(vec![adapter("codex", 2)]),
                &running(vec![adapter("codex", 3)]),
                &no_agent
            )
            .is_empty()
        );
        let no_daemon = NotificationPreferences {
            agent_wont_start: true,
            daemon_stopped: false,
        };
        assert!(on_daemon_change(&running(vec![]), &DaemonView::Stopped, &no_daemon).is_empty());
        assert_eq!(
            stuck(on_daemon_change(
                &running(vec![adapter("codex", 2)]),
                &running(vec![adapter("codex", 3)]),
                &no_daemon
            )),
            [("codex".to_owned(), 3)]
        );
        // Il telefono che aspetta non si spegne: non passa dalle preferenze.
        assert_eq!(
            on_pairing_change(&listening(), &awaiting(), false),
            Some(waiting())
        );
    }

    #[test]
    fn every_adapter_is_announced_on_its_own() {
        let before = running(vec![adapter("codex", 2), adapter("gemini", 0)]);
        let after = running(vec![
            adapter("codex", 3),
            adapter("gemini", 0),
            adapter("claude-code", 3),
        ]);
        let mut announced = stuck(on_daemon_change(&before, &after, &ALL));
        announced.sort();
        assert_eq!(
            announced,
            [("claude-code".to_owned(), 3), ("codex".to_owned(), 3)]
        );
        // Senza riepilogo dell'hub non c'è nulla da leggere.
        assert!(on_daemon_change(&DaemonView::Stopped, &after, &ALL).is_empty());
        let bare = DaemonView::Running {
            hub_version: "0.1.0".to_owned(),
            identity: IdentityView::NotInitialized,
            hub: None,
            channel: None,
            build_id: None,
        };
        assert!(on_daemon_change(&bare, &after, &ALL).is_empty());
        assert!(on_daemon_change(&after, &bare, &ALL).is_empty());
    }

    #[test]
    fn a_daemon_that_stops_on_its_own_is_announced_and_one_that_is_stopped_is_not() {
        let running = running(vec![]);
        assert_eq!(
            on_daemon_change(&running, &DaemonView::Stopped, &ALL),
            [Notice::DaemonStopped]
        );
        // «Stop daemon» e «Restart» dell'applicazione passano da `stopping`:
        // il daemon fermo che ne segue non è una notizia.
        assert!(on_daemon_change(&DaemonView::Stopping, &DaemonView::Stopped, &ALL).is_empty());
        assert!(on_daemon_change(&running, &DaemonView::Stopping, &ALL).is_empty());
        assert!(on_daemon_change(&DaemonView::Starting, &DaemonView::Stopped, &ALL).is_empty());
        assert!(on_daemon_change(&DaemonView::Stopped, &running, &ALL).is_empty());
        // Un errore del canale non è un daemon che si è fermato.
        assert!(
            on_daemon_change(
                &running,
                &DaemonView::Error {
                    kind: ErrorKind::Transport,
                    message: String::new()
                },
                &ALL
            )
            .is_empty()
        );
    }

    #[test]
    fn sessions_that_wait_do_not_notify() {
        // Le richieste degli agenti restano sul telefono: una sessione in
        // attesa non è una notifica del computer.
        let waiting = SessionCountsView {
            total: 2,
            ended: 0,
            by_state: vec![SessionStateCountView {
                state: totum_contract::surface_c::SessionState::Approval,
                count: 2,
            }],
        };
        let mut after = running(vec![]);
        if let DaemonView::Running { hub: Some(hub), .. } = &mut after {
            hub.sessions = waiting;
        }
        assert!(on_daemon_change(&running(vec![]), &after, &ALL).is_empty());
    }

    const ID: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
    const EXPIRES: u64 = 1_765_450_000_000;

    fn awaiting() -> PairingView {
        PairingView::AwaitingConfirmation {
            pairing_id: ID.to_owned(),
            expires_at_ms: EXPIRES,
            pending: PendingView {
                name: "Pixel 8".to_owned(),
                fingerprint: "0123456789abcdef".to_owned(),
                code: "48120937".to_owned(),
                controller_id: "1f2e3d4c5b6a79881f2e3d4c5b6a7988".to_owned(),
            },
        }
    }

    fn listening() -> PairingView {
        PairingView::Listening {
            pairing_id: ID.to_owned(),
            expires_at_ms: EXPIRES,
        }
    }

    fn report(phase: PairingPhase, pending: Option<PairingPending>) -> PairingStatusReport {
        PairingStatusReport {
            phase,
            pairing_id: Some(ID.to_owned()),
            expires_at_ms: Some(EXPIRES),
            pending,
            reason: None,
            conflict: None,
        }
    }

    fn phone() -> PairingPending {
        PairingPending {
            code: "48120937".to_owned(),
            name: "Pixel 8".to_owned(),
            fingerprint: "0123456789abcdef".to_owned(),
            controller_id: "1f2e3d4c5b6a79881f2e3d4c5b6a7988".to_owned(),
        }
    }

    fn waiting() -> Notice {
        Notice::PhoneWaiting {
            name: "Pixel 8".to_owned(),
            code: "4812 0937".to_owned(),
        }
    }

    #[test]
    fn a_phone_that_waits_is_announced_once_unless_the_window_has_the_focus() {
        assert_eq!(
            on_pairing_change(&listening(), &awaiting(), false),
            Some(waiting())
        );
        assert_eq!(on_pairing_change(&listening(), &awaiting(), true), None);
        // Il rapporto ripetuto non è un cambiamento, e la fine della finestra
        // non è un telefono che aspetta.
        assert_eq!(on_pairing_change(&awaiting(), &awaiting(), false), None);
        let confirmed = PairingView::Confirmed {
            pairing_id: ID.to_owned(),
            name: Some("Pixel 8".to_owned()),
        };
        assert_eq!(on_pairing_change(&awaiting(), &confirmed, false), None);
        assert_eq!(on_pairing_change(&listening(), &confirmed, false), None);

        // Con il tracker vero: un solo annuncio per finestra, anche se il
        // telefono resta in attesa per molti rapporti.
        let mut tracker = Tracker::new(ID, EXPIRES);
        let mut announced = Vec::new();
        for _ in 0..3 {
            if let Some(change) = tracker.poll(Poll::Report(&report(
                PairingPhase::AwaitingConfirmation,
                Some(phone()),
            ))) {
                announced.extend(on_pairing_change(&change.previous, &change.next, false));
            }
        }
        assert_eq!(announced, [waiting()]);
    }

    #[test]
    fn the_texts_are_those_of_the_specification() {
        let labels = Labels::for_language("en").expect("en.json ha i testi delle notifiche");
        assert_eq!(
            texts(&labels, &Notice::DaemonStopped),
            (
                "The daemon stopped".to_owned(),
                "Your phones no longer get updates.".to_owned()
            )
        );
        assert_eq!(
            texts(
                &labels,
                &Notice::AgentWontStart {
                    adapter: "codex".to_owned(),
                    failures: 3
                }
            ),
            (
                "codex won't start".to_owned(),
                "3 failed attempts in a row. Totum keeps retrying.".to_owned()
            )
        );
        // Il plurale segue il conteggio, come nella webview.
        assert_eq!(
            texts(
                &labels,
                &Notice::AgentWontStart {
                    adapter: "codex".to_owned(),
                    failures: 1
                }
            )
            .1,
            "1 failed attempt in a row. Totum keeps retrying.".to_owned()
        );
        assert_eq!(
            texts(
                &labels,
                &Notice::PhoneWaiting {
                    name: "Pixel 8".to_owned(),
                    code: "4812 0937".to_owned()
                }
            ),
            (
                "A phone wants to connect".to_owned(),
                "“Pixel 8” is waiting for your confirmation. Code 4812 0937.".to_owned()
            )
        );
        // L'altra lingua ha i suoi testi, non l'inglese.
        let italian = Labels::for_language("it").expect("it.json ha i testi delle notifiche");
        assert_eq!(
            texts(&italian, &Notice::DaemonStopped).0,
            "Il daemon si è fermato"
        );
    }

    #[test]
    fn an_installed_version_is_announced_with_its_number_and_the_way_to_the_page() {
        let labels = Labels::for_language("en").expect("en.json ha i testi delle notifiche");
        assert_eq!(
            texts(
                &labels,
                &Notice::Installed {
                    version: "1.2.0".to_owned()
                }
            ),
            (
                "Totum 1.2.0 is installed".to_owned(),
                "See what's new".to_owned()
            )
        );
        let italian = Labels::for_language("it").expect("it.json ha i testi delle notifiche");
        assert_eq!(
            texts(
                &italian,
                &Notice::Installed {
                    version: "1.2.0".to_owned()
                }
            ),
            (
                "Totum 1.2.0 è installato".to_owned(),
                "Guarda le novità".to_owned()
            )
        );
    }

    #[test]
    fn an_update_that_is_ready_is_announced_with_its_version_and_what_happens_next() {
        let labels = Labels::for_language("en").expect("en.json ha i testi delle notifiche");
        assert_eq!(
            texts(
                &labels,
                &Notice::UpdateReady {
                    version: "1.2.0".to_owned()
                }
            ),
            (
                "Update ready".to_owned(),
                "Totum 1.2.0 installs when you restart. No session is lost.".to_owned()
            )
        );
        let italian = Labels::for_language("it").expect("it.json ha i testi delle notifiche");
        let (title, body) = texts(
            &italian,
            &Notice::UpdateReady {
                version: "1.2.0".to_owned(),
            },
        );
        assert_eq!(title, "Aggiornamento pronto");
        assert!(body.contains("1.2.0"), "{body}");
        assert_ne!(
            body,
            "Totum 1.2.0 installs when you restart. No session is lost."
        );
    }
}
