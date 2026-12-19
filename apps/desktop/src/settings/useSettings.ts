// Le preferenze dell'applicazione nella webview (DA4): lette dal processo una
// volta, prima del primo render di una finestra, e cambiate soltanto passando
// da `updateSettings`, che fa scrivere il documento al processo. Ogni
// cambiamento arriva a tutte le finestre con l'evento `settings-changed`, e in
// un solo posto — `accept` — applica lingua e aspetto al documento.
// Nessun polling.

import { useEffect, useSyncExternalStore } from "react";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { fetchSettings, onSettingsChanged, saveSettings } from "./api";
import { applySettings, watchSystemTheme } from "./theme";
import type { SettingsPatch, SettingsView } from "./types";

/** I valori iniziali, gli stessi di `settings.rs`: valgono finché il processo
 * non ha risposto, e restano se non può. */
export const INITIAL_SETTINGS: SettingsView = {
  language: "en",
  appearance: "system",
  notifications: { agentWontStart: true, daemonStopped: true },
  updates: { channel: "stable", autoDownload: true },
  effectiveLanguage: "en",
  systemLanguages: [],
  onboarding: "pending",
  whatsNewUnseen: false,
};

let current: SettingsView = INITIAL_SETTINGS;
const listeners = new Set<() => void>();

/** Una vista nuova dal processo: la memorizza, la applica al documento e la
 * dice a chi ascolta. */
function accept(view: SettingsView): void {
  current = view;
  for (const listener of listeners) {
    listener();
  }
  void applySettings(view).catch((failure: unknown) => console.error(failure));
}

/** Le preferenze dal processo, prima del primo render: così la pagina nasce
 * già nella lingua e nell'aspetto giusti, senza passare dall'inglese. Se il
 * processo non risponde, restano i valori iniziali. */
export async function loadSettings(): Promise<void> {
  try {
    accept(await fetchSettings());
  } catch (failure: unknown) {
    console.error(failure);
    accept(INITIAL_SETTINGS);
  }
}

function currentSettings(): SettingsView {
  return current;
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Le preferenze correnti, aggiornate a ogni cambiamento: la finestra che le
 * usa cambia lingua e aspetto con l'evento, come ogni altra. */
export function useSettings(): SettingsView {
  const view = useSyncExternalStore(subscribe, currentSettings, currentSettings);

  useEffect(() => {
    let disposed = false;
    const unlistens: UnlistenFn[] = [];
    const keep = (unlisten: UnlistenFn) => {
      if (disposed) {
        unlisten();
      } else {
        unlistens.push(unlisten);
      }
    };
    const failed = (failure: unknown) => console.error(failure);
    onSettingsChanged(accept).then(keep, failed);
    return () => {
      disposed = true;
      for (const unlisten of unlistens) {
        unlisten();
      }
    };
  }, []);

  // Con l'aspetto di sistema, il tema segue il sistema.
  useEffect(() => watchSystemTheme(view.appearance), [view.appearance]);

  return view;
}

/** Cambia una parte delle preferenze: il processo scrive il documento e
 * restituisce la vista nuova, che è applicata subito — l'evento la porterà
 * poi alle altre finestre. Rifiuta con l'errore tipizzato del comando. */
export async function updateSettings(patch: Partial<SettingsPatch>): Promise<SettingsView> {
  const view = await saveSettings({
    language: current.language,
    appearance: current.appearance,
    notifications: current.notifications,
    updates: current.updates,
    ...patch,
  });
  accept(view);
  return view;
}
