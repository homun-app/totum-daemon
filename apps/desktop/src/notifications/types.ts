// Specchio dei tipi serializzabili del processo Rust (`src-tauri/src/notifications`):
// la stessa forma in camelCase, tenuta a mano allineata.

/** Il permesso delle notifiche come lo riporta il plugin. Sui sistemi desktop
 * risponde sempre `granted`: su macOS è il sistema a chiedere alla prima
 * notifica. */
export type NotificationPermission = "granted" | "denied" | "prompt";
