// Specchio dei tipi serializzabili del processo Rust (`src-tauri/src/settings`
// e `daemon::offline`): la stessa forma in camelCase, tenuta a mano allineata.

/** La lingua dell'interfaccia: una di quelle incluse, oppure quella di sistema
 * quando è inclusa. */
export type Language = "system" | "en" | "it";

export type Appearance = "system" | "light" | "dark";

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
};

export type SettingsView = SettingsPatch & {
  /** `en` oppure `it`: quella scelta, oppure quella di sistema se è inclusa,
   * altrimenti l'inglese. */
  effectiveLanguage: string;
  /** Le lingue preferite sul sistema, già ridotte al sottotag primario. */
  systemLanguages: string[];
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
