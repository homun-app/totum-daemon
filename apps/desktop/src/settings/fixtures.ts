// Fixture delle preferenze per le prove: gli stessi documenti che il processo
// Rust invia alla webview, con dati inventati di prova.

import type { SettingsView } from "./types";

/** I valori iniziali: inglese, aspetto di sistema, tutto acceso. */
export const initial: SettingsView = {
  language: "en",
  appearance: "system",
  notifications: { agentWontStart: true, daemonStopped: true },
  updates: { channel: "stable", autoDownload: true },
  effectiveLanguage: "en",
  systemLanguages: ["en"],
  onboarding: "pending",
  whatsNewUnseen: false,
};

/** L'italiano scelto, col tema scuro e una notifica spenta. */
export const italian: SettingsView = {
  language: "it",
  appearance: "dark",
  notifications: { agentWontStart: false, daemonStopped: true },
  updates: { channel: "beta", autoDownload: false },
  effectiveLanguage: "it",
  systemLanguages: ["it"],
  onboarding: "done",
  whatsNewUnseen: false,
};

/** La lingua di sistema, inclusa: è quella in uso. */
export const systemItalian: SettingsView = {
  ...initial,
  language: "system",
  effectiveLanguage: "it",
  systemLanguages: ["fr", "it"],
};

/** La lingua di sistema, non inclusa: vale l'inglese. */
export const systemEnglish: SettingsView = {
  ...initial,
  language: "system",
  effectiveLanguage: "en",
  systemLanguages: ["fr", "de"],
};
