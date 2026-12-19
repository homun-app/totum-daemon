// Letture dell'avvio al login, pure: dallo stato letto dal processo alle righe
// che l'interruttore mostra sotto di sé, e gli agenti che il primo avvio può
// collegare. Nessun testo qui: i testi vengono dai file di lingua nei
// componenti.

import { agentAction, agentState } from "../agents/format";
import type { AgentRow } from "../agents/types";
import type { CommandError } from "../daemon/types";
import type { AutostartView, PartView } from "./types";

/** Una riga sotto l'interruttore dell'avvio al login. */
export type AutostartNote =
  /** Ne manca una: da riparare. */
  | { key: "partial" }
  /** Registrata, ma l'utente l'ha spenta nelle impostazioni di sistema. */
  | { key: "requiresApproval" }
  /** L'applicazione non si può registrare qui: fuori dal pacchetto installato. */
  | { key: "notInBundle" }
  /** Il sistema non ha il meccanismo. */
  | { key: "unsupportedSystem" }
  /** Al posto della registrazione c'è un oggetto che non si riconosce. */
  | { key: "incompatible"; detail: string }
  /** DA7e: c'è ancora l'elemento di avvio di una versione precedente, da
   * sostituire con quello dell'applicazione. */
  | { key: "legacy"; detail: string }
  /** Leggere non è riuscito. */
  | { key: "failed"; error: CommandError };

/** Le righe da mostrare, nell'ordine: prima l'impostazione parziale, poi ciò
 * che riguarda l'applicazione e poi il daemon. Gli avvisi senza dettagli si
 * mostrano una volta sola; le diagnosi di un oggetto non riconosciuto o di una
 * lettura fallita si mostrano tutte, perché riguardano oggetti diversi. */
export function notes(view: AutostartView): AutostartNote[] {
  const ofPart = (part: PartView): AutostartNote[] => {
    switch (part.state) {
      case "requiresApproval":
        return [{ key: "requiresApproval" }];
      case "unavailable":
        return [{ key: part.reason }];
      case "incompatible":
        return [{ key: "incompatible", detail: part.detail }];
      case "legacy":
        return [{ key: "legacy", detail: part.detail }];
      case "failed":
        return [{ key: "failed", error: { kind: part.kind, message: part.message } }];
      default:
        return [];
    }
  };
  const shown: AutostartNote[] = view.partial ? [{ key: "partial" }] : [];
  for (const note of [...ofPart(view.app), ...ofPart(view.daemon)]) {
    const once = note.key === "requiresApproval" || note.key === "unsupportedSystem";
    if (once && shown.some((seen) => seen.key === note.key)) {
      continue;
    }
    shown.push(note);
  }
  return shown;
}

/** Gli agenti che il primo avvio può collegare: trovati sul computer, con il
 * connettore di questa build, e non ancora collegati. */
export function connectable(rows: AgentRow[] | null): AgentRow[] {
  return (rows ?? []).filter((row) => agentAction(agentState(row, null)) === "connect");
}

/** `["Claude Code", "ZCode"]` diventa `Claude Code and ZCode`; con tre,
 * `Claude Code, ZCode and Altro`. */
export function joinNames(names: readonly string[], conjunction: string): string {
  const [first, ...rest] = names;
  if (first === undefined) {
    return "";
  }
  const last = rest.pop();
  if (last === undefined) {
    return first;
  }
  return `${[first, ...rest].join(", ")} ${conjunction} ${last}`;
}
