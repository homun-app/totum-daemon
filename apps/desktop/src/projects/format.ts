// Letture dei progetti, pure: ciò che impedisce un'aggiunta e l'avviso di una
// cartella fuori dalla radice osservata. Nessun testo qui: i testi vengono dai
// file di lingua nei componenti, tranne il nome di un agente, che è quello
// della pagina Agents.

import type { TFunction } from "i18next";
import type { DaemonView } from "../daemon/types";
import type { Outside, ProjectsView } from "./types";

/** Ciò che spegne «Add…»: senza radice di stato non c'è dove scrivere
 * (`unset`), e al limite dei progetti l'elenco è pieno (`full`). */
export type Unaddable = "unset" | "full";

export function unaddable(view: DaemonView | null, projects: ProjectsView | null): Unaddable | null {
  if (view?.state === "error" && view.kind === "stateAbsent") {
    return "unset";
  }
  if (projects !== null && projects.projects.length >= projects.limit) {
    return "full";
  }
  return null;
}

/** Il nome con cui la pagina Agents nomina un agente; gli altri restano col
 * nome della voce in `adapters.json`. */
function agentName(agent: string, t: TFunction): string {
  return agent === "claude-code" || agent === "zcode" ? t(`agentsPage.names.${agent}`) : agent;
}

/** L'avviso, una riga per agente che da quella cartella non può partire. */
export function outsideNotes(outside: Outside[], t: TFunction): string[] {
  return outside.map(({ agent, root }) =>
    t("projectsPage.outside", { agent: agentName(agent, t), root }),
  );
}
