// I comandi Tauri del permesso delle notifiche (DA5): è il processo Rust a
// chiederlo al plugin, perché la webview non ha il permesso di mostrarne.

import { call } from "../daemon/api";
import type { NotificationPermission } from "./types";

export const fetchNotificationPermission = () =>
  call<NotificationPermission>("notification_permission");
/** Chiede il permesso con «Allow…» e riporta la risposta. */
export const requestNotificationPermission = () =>
  call<NotificationPermission>("notification_request");
