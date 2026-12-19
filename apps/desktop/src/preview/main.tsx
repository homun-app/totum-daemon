// L'anteprima nel browser, per lo sviluppo soltanto: non entra nel pacchetto,
// perché `vite.config.ts` elenca le quattro pagine vere e questa non c'è.
// Monta le finestre vere dell'applicazione — popover, Connections, pairing,
// benvenuto — sopra un processo Rust finto: ogni scenario risponde ai comandi
// Tauri con dati di prova e fa le stesse chiamate che farebbe l'applicazione.
// Serve a guardare l'interfaccia senza Tauri e senza daemon, per esempio per
// le schermate di una revisione grafica:
//
//   pnpm dev                                   # poi, nel browser,
//   http://localhost:1420/preview.html?scenario=<nome>
//
// `preview.html?list` lascia gli scenari in `window.__PREVIEW_LIST__` (nome,
// titolo e dimensioni della bozza grafica); `lang=it` e `theme=light` cambiano
// la lingua e l'aspetto di qualunque scenario; a montaggio finito
// `window.__PREVIEW_READY__` è vero. I dati sono inventati, come nelle fixture
// delle prove: nessun valore vero di un account.
//
// Connections si mostra come su macOS, con la barra del titolo sovrapposta al
// contenuto e i pulsanti di sistema nella barra laterale (AD-069) — è la forma
// della bozza —; `titlebar=native` mostra quella di Windows e di Linux, senza
// il posto dei pulsanti. I pulsanti di sistema, l'ombra del popover e la barra
// del titolo vera sono del sistema e qui non ci sono. Manca anche l'altezza
// del popover: nella finestra vera segue il contenuto (`usePopoverFit` e
// `popover_fit`), qui è quella della finestra del browser.

import type { ReactElement } from "react";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { backendOf, REAL_SIZES, SCENARIOS, tools, type Scenario } from "./scenarios";

declare global {
  interface Window {
    /** Vero quando lo scenario è montato e le sue azioni sono finite. */
    __PREVIEW_READY__?: boolean;
    /** Gli scenari, con `preview.html?list`. */
    __PREVIEW_LIST__?: {
      name: string;
      title: string;
      window: Scenario["window"];
      /** Le dimensioni della finestra nella bozza grafica; l'altezza è
       * `null` quando segue il contenuto. */
      width: number;
      height: number | null;
      /** Le dimensioni della finestra vera. */
      real: { width: number; height: number };
      /** Lo scenario preme pulsanti per arrivare allo stato da guardare. */
      actions: boolean;
    }[];
  }
}

const params = new URLSearchParams(window.location.search);

if (params.has("list")) {
  window.__PREVIEW_LIST__ = SCENARIOS.map((scenario) => ({
    name: scenario.name,
    title: scenario.title,
    window: scenario.window,
    width: scenario.size.width,
    height: scenario.size.height === "auto" ? null : scenario.size.height,
    real: REAL_SIZES[scenario.window],
    actions: scenario.after !== undefined,
  }));
} else {
  const base = SCENARIOS.find((candidate) => candidate.name === params.get("scenario"));
  if (base === undefined) {
    document.body.textContent = `Scenario sconosciuto: «${params.get("scenario")}». L'elenco è in preview.html?list.`;
    throw new Error("scenario sconosciuto");
  }
  const scenario: Scenario = {
    ...base,
    lang: params.get("lang") === "it" ? "it" : params.get("lang") === "en" ? "en" : base.lang,
    theme: params.get("theme") === "light" ? "light" : params.get("theme") === "dark" ? "dark" : base.theme,
  };
  document.documentElement.lang = scenario.lang;
  // Il corpo dice quale finestra è — quella del popover non ha fondo, perché
  // è trasparente — e la radice, per Connections, se la barra del titolo è
  // sovrapposta al contenuto: lo scrive qui come lo scrive il processo su macOS.
  document.body.dataset.window = scenario.window;
  if (scenario.window === "connections" && params.get("titlebar") !== "native") {
    document.documentElement.dataset.titleBar = "overlay";
  }
  mockWindows(scenario.window);
  const backend = backendOf(scenario);
  mockIPC((command, payload) => backend(command, payload as Record<string, unknown> | undefined), {
    shouldMockEvents: true,
  });

  const { mount } = await import("../mount");
  await mount(await elementOf(scenario.window));
  await scenario.after?.(tools());
  // Due fotogrammi: il layout di ciò che le azioni hanno cambiato è quello.
  await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  window.__PREVIEW_READY__ = true;
}

async function elementOf(window: Scenario["window"]): Promise<ReactElement> {
  const { createElement } = await import("react");
  switch (window) {
    case "popover": {
      const { default: App } = await import("../App");
      return createElement(App);
    }
    case "connections": {
      const { ConnectionsWindow } = await import("../ConnectionsWindow");
      return createElement(ConnectionsWindow);
    }
    case "pairing": {
      const { PairingWindow } = await import("../PairingWindow");
      return createElement(PairingWindow);
    }
    default: {
      const { WelcomeWindow } = await import("../WelcomeWindow");
      return createElement(WelcomeWindow);
    }
  }
}
