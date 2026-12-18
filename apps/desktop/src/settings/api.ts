// I comandi Tauri delle preferenze dell'applicazione (DA4) e il suo evento:
// il processo Rust è l'unico che legge e scrive `settings.json`, `channel.json`
// e l'identità dell'hub; la webview riceve le viste e gli errori tipizzati.

import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { call } from "../daemon/api";
import type { DaemonView } from "../daemon/types";
import type { ChannelConfig, ResetOutcome, SettingsPatch, SettingsView } from "./types";

export const SETTINGS_EVENT = "settings-changed";

export const fetchSettings = () => call<SettingsView>("settings_get");
export const saveSettings = (patch: SettingsPatch) =>
  call<SettingsView>("settings_set", { patch });
/** La configurazione dell'ascolto, senza lock e senza creare nulla. */
export const fetchChannelConfig = () => call<ChannelConfig>("channel_config");
/** Accende o spegne l'ascolto: ferma il daemon se serve, scrive e lo riavvia. */
export const setChannel = (enabled: boolean) => call<DaemonView>("set_channel", { enabled });
/** Azzera l'identità: la conferma è già stata scritta dall'utente. */
export const resetIdentity = () => call<ResetOutcome>("reset_identity");
/** Il primo avvio è concluso (DA5): il benvenuto non si apre più e la finestra si chiude. */
export const finishOnboarding = () => call<void>("onboarding_finish");
/** «Show the welcome again» (DA5): rimette il primo avvio in attesa e apre il benvenuto. */
export const showWelcome = () => call<void>("show_welcome");

export function onSettingsChanged(handler: (view: SettingsView) => void): Promise<UnlistenFn> {
  return listen<SettingsView>(SETTINGS_EVENT, (event) => handler(event.payload));
}
