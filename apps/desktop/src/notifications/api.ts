// I comandi Tauri del permesso delle notifiche (DA5, DA7e): è il processo
// Rust a chiederlo — al plugin, o su macOS in pacchetto al centro notifiche di
// Apple, con la vera domanda di sistema —, perché la webview non ha il
// permesso di mostrarne.

import { call } from "../daemon/api";
import type { NotificationPermission } from "./types";

export const fetchNotificationPermission = () =>
  call<NotificationPermission>("notification_permission");
/** Chiede il permesso con «Allow…» e riporta lo stato che ne segue. */
export const requestNotificationPermission = () =>
  call<NotificationPermission>("notification_request");
/** «Open System Settings» (DA7e): apre il pannello delle notifiche di
 * Impostazioni di Sistema. */
export const openNotificationSettings = () => call<void>("open_notification_settings");
