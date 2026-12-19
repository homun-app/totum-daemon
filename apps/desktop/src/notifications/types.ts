// Specchio dei tipi serializzabili del processo Rust (`src-tauri/src/notifications`):
// la stessa forma in camelCase, tenuta a mano allineata.

/** Il permesso delle notifiche, negli stati del centro notifiche di Apple
 * (`UNAuthorizationStatus`). Da DA7e, su macOS in pacchetto, è quello vero;
 * altrove come lo riporta il plugin — sui sistemi desktop sempre
 * `authorized` —; su macOS fuori dal pacchetto non si può sapere. */
export type NotificationPermission =
  /** Da chiedere: il sistema non ha ancora una risposta dell'utente. */
  | "notDetermined"
  /** Negato: l'utente le ha spente nelle impostazioni di sistema. */
  | "denied"
  /** Concesso: le notifiche si possono mostrare. */
  | "authorized"
  /** Qui non si può sapere né chiedere: fuori dall'app installata. */
  | "unavailable";
