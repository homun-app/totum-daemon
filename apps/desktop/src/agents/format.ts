// Letture degli agenti, pure: dalla riga del processo e dalla vista del
// daemon allo stato che la riga mostra, e le modifiche esatte come il foglio
// le elenca. Nessun testo qui: i testi vengono dai file di lingua nei
// componenti.

import type { DaemonView } from "../daemon/types";
import type { AgentRow, Change, ChangeKind } from "./types";

/** Lo stato di una riga. Collegato è chi ha la voce in `adapters.json`: lo
 * stato dell'adapter — pronto, in avvio o in attesa di un nuovo tentativo —
 * viene dal riepilogo dell'hub, finché il daemon risponde. */
export type AgentState =
  | "unsupportedWindows"
  | "unsupportedSystem"
  | "unavailable"
  | "notFound"
  | "installed"
  | "connected"
  | "starting"
  | "waiting";

export function agentState(row: AgentRow, view: DaemonView | null): AgentState {
  if (row.support === "notOnWindows") {
    return "unsupportedWindows";
  }
  if (row.support === "notOnSystem") {
    return "unsupportedSystem";
  }
  if (!row.available) {
    return "unavailable";
  }
  if (row.configured) {
    const adapter = runningAdapter(row, view);
    if (adapter?.state === "backoff") {
      return "waiting";
    }
    if (adapter?.state === "starting") {
      return "starting";
    }
    return "connected";
  }
  return row.found === null ? "notFound" : "installed";
}

function runningAdapter(row: AgentRow, view: DaemonView | null) {
  if (view === null || view.state !== "running" || view.hub === null) {
    return undefined;
  }
  return view.hub.adapters.find((adapter) => adapter.name === row.id);
}

/** Il dettaglio sotto lo stato. `failures` conta le cadute di fila. */
export type AgentDetail =
  | { key: "ready" }
  | { key: "starting" }
  | { key: "enabled" }
  | { key: "retry" }
  | { key: "failures"; failures: number }
  | { key: "installed" }
  | { key: "notFound" }
  | { key: "unavailable" }
  | { key: "notOnWindows" }
  | { key: "notOnSystem" };

export function agentDetail(row: AgentRow, view: DaemonView | null): AgentDetail {
  switch (agentState(row, view)) {
    case "waiting": {
      const failures = runningAdapter(row, view)?.consecutiveFailures ?? 0;
      return failures > 0 ? { key: "failures", failures } : { key: "retry" };
    }
    case "starting":
      return { key: "starting" };
    // Con il daemon fermo, o senza il riepilogo dell'hub, dell'adapter si sa
    // soltanto che è abilitato: non si dice che è pronto.
    case "connected":
      return runningAdapter(row, view)?.state === "ready" ? { key: "ready" } : { key: "enabled" };
    case "installed":
      return { key: "installed" };
    case "notFound":
      return { key: "notFound" };
    case "unavailable":
      return { key: "unavailable" };
    case "unsupportedWindows":
      return { key: "notOnWindows" };
    case "unsupportedSystem":
      return { key: "notOnSystem" };
  }
}

export type AgentAction = "connect" | "disconnect";

/** Ciò che la riga offre: collegare uno strumento trovato e non collegato,
 * scollegare uno collegato. Il resto non ha azioni. */
export function agentAction(state: AgentState): AgentAction | null {
  if (state === "installed") {
    return "connect";
  }
  if (state === "connected" || state === "starting" || state === "waiting") {
    return "disconnect";
  }
  return null;
}

/** Il punto davanti allo stato: verde se collegato, ambra se aspetta. */
export function agentDot(state: AgentState): "running" | "pending" | null {
  if (state === "connected") {
    return "running";
  }
  if (state === "waiting" || state === "starting") {
    return "pending";
  }
  return null;
}

/** Il suffisso delle chiavi di lingua di uno stato: lo stesso vale per il
 * suo dettaglio, così i due non si separano. */
export type AgentStateKey =
  | "notOnWindows"
  | "notOnSystem"
  | "unavailable"
  | "notFound"
  | "installed"
  | "connected"
  | "starting"
  | "waiting";

export function agentStateKey(state: AgentState): AgentStateKey {
  switch (state) {
    case "unsupportedWindows":
      return "notOnWindows";
    case "unsupportedSystem":
      return "notOnSystem";
    default:
      return state;
  }
}

/** Le modifiche esatte, raggruppate per ciò che sono e nell'ordine in cui
 * avvengono: i comandi, i file, la voce aggiunta, la voce tolta. */
export type ChangeGroup = { kind: ChangeKind; texts: string[] };

const CHANGE_ORDER: readonly ChangeKind[] = ["command", "file", "adapter", "removal"];

export function groupChanges(changes: Change[]): ChangeGroup[] {
  return CHANGE_ORDER.flatMap((kind) => {
    const texts = changes.filter((change) => change.kind === kind).map((change) => change.text);
    return texts.length > 0 ? [{ kind, texts }] : [];
  });
}
