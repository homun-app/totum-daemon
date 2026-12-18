// Letture delle preferenze, pure: dalla vista del processo alle scelte che
// l'interfaccia mostra. Nessun testo qui: i testi vengono dai file di lingua
// nei componenti.

import { isInstalled, type InstalledLanguage } from "../i18n";
import type { SettingsView } from "./types";

/** La parola da scrivere per confermare l'azzeramento dell'identità. È
 * l'identificativo della conferma, uguale in ogni lingua: nei testi arriva
 * come valore, mai scritto nel componente. */
export const RESET_CONFIRMATION = "reset";

/** La conferma scritta vale anche con spazi attorno e in maiuscolo. */
export function resetConfirmed(typed: string): boolean {
  return typed.trim().toLowerCase() === RESET_CONFIRMATION;
}

/** La lingua che il selettore mostra: quella scelta oppure, con la lingua di
 * sistema, quella davvero in uso. */
export function selectableLanguage(settings: SettingsView): InstalledLanguage {
  const language = settings.language === "system" ? settings.effectiveLanguage : settings.language;
  return isInstalled(language) ? language : "en";
}

/** La prima lingua preferita del sistema che sia fra quelle incluse, se c'è. */
export function installedSystemLanguage(settings: SettingsView): InstalledLanguage | null {
  return settings.systemLanguages.find(isInstalled) ?? null;
}
