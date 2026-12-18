// L'aspetto e la lingua applicati al documento (DA4): pure le decisioni,
// imperativa l'applicazione. L'aspetto scelto — o quello di sistema — diventa
// l'attributo `data-theme` della radice, da cui il foglio di stile legge i
// colori; la lingua è quella decisa dal processo Rust.

import i18n from "../i18n";
import type { SettingsView } from "./types";

export type Theme = "light" | "dark";

/** Il tema davvero in uso: con `system` è quello che il sistema preferisce. */
export function effectiveTheme(appearance: SettingsView["appearance"], systemPrefersDark: boolean): Theme {
  if (appearance === "system") {
    return systemPrefersDark ? "dark" : "light";
  }
  return appearance;
}

function darkQuery(): MediaQueryList | null {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return null;
  }
  return window.matchMedia("(prefers-color-scheme: dark)");
}

export function systemPrefersDark(): boolean {
  return darkQuery()?.matches ?? false;
}

export function applyTheme(theme: Theme): void {
  document.documentElement.dataset.theme = theme;
}

/** Segue il sistema finché l'aspetto scelto è il suo; restituisce ciò che
 * toglie l'ascolto. Fuori dal browser — nelle prove — non c'è nulla da seguire. */
export function watchSystemTheme(appearance: SettingsView["appearance"]): () => void {
  const query = darkQuery();
  if (query === null) {
    return () => {};
  }
  const refresh = () => applyTheme(effectiveTheme(appearance, query.matches));
  refresh();
  query.addEventListener("change", refresh);
  return () => query.removeEventListener("change", refresh);
}

/** Applica una vista delle preferenze: l'aspetto subito, la lingua appena
 * i18next l'ha cambiata. Il documento dichiara la lingua, così che le
 * tecnologie assistive la pronuncino correttamente. */
export async function applySettings(view: SettingsView): Promise<void> {
  applyTheme(effectiveTheme(view.appearance, systemPrefersDark()));
  if (i18n.language !== view.effectiveLanguage) {
    await i18n.changeLanguage(view.effectiveLanguage);
  }
  document.documentElement.lang = view.effectiveLanguage;
}
