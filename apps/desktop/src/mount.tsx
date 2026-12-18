// Il punto di partenza comune alle tre finestre: lingua del documento,
// carattere e foglio di stile. Ogni finestra ha la sua pagina HTML e il suo
// componente. Prima del render arrivano le preferenze dal processo (DA4), così
// la pagina nasce già nella lingua e nell'aspetto scelti, senza passare
// dall'inglese né da un tema per l'altro.

import { StrictMode, type ReactElement } from "react";
import { createRoot } from "react-dom/client";
import i18n from "./i18n";
import { loadSettings } from "./settings/useSettings";
import "@fontsource-variable/geist/wght.css";
import "./styles.css";

export async function mount(element: ReactElement) {
  await loadSettings();
  // La lingua dell'interfaccia è anche la lingua dichiarata del documento,
  // così che le tecnologie assistive la pronuncino correttamente.
  document.documentElement.lang = i18n.language;
  const root = document.getElementById("root");
  if (root === null) {
    throw new Error("missing #root element");
  }
  createRoot(root).render(<StrictMode>{element}</StrictMode>);
}
