// Specchio dei tipi serializzabili del processo Rust (`src-tauri/src/release_notes`):
// la stessa forma in camelCase, tenuta a mano allineata. Le note di rilascio
// stanno nel pacchetto, un file per lingua (`src-tauri/resources/release-notes`),
// e arrivano qui come vista tipizzata: il file non raggiunge mai la webview.

import type { AgentId } from "../agents/types";

/** Che cosa annuncia una voce delle note. */
export type ItemKind = "integration" | "feature" | "fix";

/** Una voce delle note di una versione. L'agente c'è soltanto per
 * un'integrazione, ed è un identificatore della tabella chiusa degli adapter. */
export type ReleaseItem = {
  kind: ItemKind;
  title: string;
  text: string;
  agent: AgentId | null;
};

/** Una versione con le sue voci; `date` è il giorno del rilascio, `YYYY-MM-DD`. */
export type ReleaseView = {
  version: string;
  date: string;
  items: ReleaseItem[];
};

/** Le voci delle versioni contate, per genere. */
export type Counts = {
  integrations: number;
  features: number;
  fixes: number;
};

export type WhatsNewView = {
  /** La versione in esecuzione. */
  appVersion: string;
  /** Quando la versione in esecuzione è stata avviata la prima volta su
 * questo computer: la data mostrata come «installed». */
  installedAtMs: number | null;
  /** La versione le cui note sono state viste la volta prima, quando dopo di
 * lei c'è qualcosa da mostrare: le novità si contano da lì. */
  previousVersion: string | null;
  counts: Counts;
  /** Il riassunto della versione installata, quando non si conta da una
 * versione precedente. */
  summary: string | null;
  /** Le schede: integrazioni e funzioni delle versioni contate. */
  cards: ReleaseItem[];
  /** La versione installata con le sue note; `null` se non ne ha. */
  installed: ReleaseView | null;
  /** Le versioni precedenti che hanno note, dalla più recente. */
  earlier: ReleaseView[];
};
