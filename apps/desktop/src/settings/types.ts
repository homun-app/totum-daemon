// Specchio dei tipi serializzabili del processo Rust (`src-tauri/src/settings`
// e `daemon::offline`): la stessa forma in camelCase, tenuta a mano allineata.
// Il primo avvio (`onboarding`, DA5) e ciò che la pagina «What's new» ricorda
// (DA7c) si leggono nella vista ma non si mandano con `SettingsPatch`:
// cambiano soltanto dai comandi loro. Le preferenze sugli aggiornamenti
// (DA7d) — il canale e il download automatico — le cambia la webview.

/** La lingua dell'interfaccia: una di quelle incluse, oppure quella di sistema
 * quando è inclusa. */
export type Language = "system" | "en" | "it";

export type Appearance = "system" | "light" | "dark";

/** Il canale degli aggiornamenti (DA7d). */
export type Channel = "stable" | "beta";

/** Le notifiche che si possono spegnere. Quella del telefono che aspetta la
 * conferma non c'è: resta sempre accesa. */
export type NotificationPreferences = {
  agentWontStart: boolean;
  daemonStopped: boolean;
};

/** Ciò che la webview manda per cambiare le preferenze: lo schema lo mette il
 * processo. */
export type SettingsPatch = {
  language: Language;
  appearance: Appearance;
  notifications: NotificationPreferences;
  /** DA7d: il canale e il download automatico. */
  updates: { channel: Channel; autoDownload: boolean };
};

/** Il primo avvio (DA5): il benvenuto è in attesa finché non è completato o
 * saltato, e allora la finestra si apre a ogni avvio. */
export type Onboarding = "pending" | "done";

export type SettingsView = SettingsPatch & {
  /** `en` oppure `it`: quella scelta, oppure quella di sistema se è inclusa,
   * altrimenti l'inglese. */
  effectiveLanguage: string;
  onboarding: Onboarding;
  /** Le lingue preferite sul sistema, già ridotte al sottotag primario. */
  systemLanguages: string[];
  /** La pagina «What's new» aspetta di essere vista per la versione in
   * esecuzione (DA7c): la sua voce nella barra laterale porta il puntino. */
  whatsNewUnseen: boolean;
};

/** La configurazione dell'ascolto del canale del controller, in sola lettura:
 * `port` è `null` finché `channel.json` non c'è. */
export type ChannelConfig = {
  enabled: boolean;
  port: number | null;
};

/** L'esito dell'azzeramento dell'identità. */
export type ResetOutcome = {
  /** L'impronta della chiave nuova, in 16 esadecimali. */
  fingerprint: string;
};

/** Lo stato del collegamento a `totum` nella cartella dell'account (AD-070):
 * un'azione facoltativa di Settings. */
export type CliToolView = {
  /** L'installazione si può fare su questo sistema e da questa esecuzione. */
  available: boolean;
  /** Il collegamento c'è già e punta al `totum` di questa applicazione. */
  installed: boolean;
  /** Il collegamento, quando si può fare. */
  link: string | null;
  /** Il `totum` del pacchetto, com'è il suo percorso su questo computer. */
  binary: string | null;
  /** Perché non si può: `unsupported`, `noBundle`, `occupied` oppure `internal`. */
  reason: "unsupported" | "noBundle" | "occupied" | "internal" | null;
};
