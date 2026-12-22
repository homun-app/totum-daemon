// Letture dei dati del daemon, pure: dai tipi del processo Rust ai numeri e
// alle forme che l'interfaccia mostra. Nessun testo qui: i testi vengono dai
// file di lingua nei componenti.

import type { AdapterView, ControllerEntry, SessionCounts, SessionState } from "./types";

/** Le sessioni che aspettano l'utente: approvazioni e domande. */
export const WAITING_STATES = ["approval", "input"] as const;

/** Gli stati delle pillole del popover, nell'ordine in cui compaiono. */
export const PILL_STATES = ["working", "approval", "input", "error"] as const;

/** Suffisso della chiave di lingua di ogni stato: `input` è la domanda. */
export const PILL_KEYS = {
  working: "working",
  approval: "approval",
  input: "question",
  error: "error",
  paused: "paused",
  offline: "offline",
  unknown: "unknown",
  completed: "completed",
} as const satisfies Record<SessionState, string>;

export function countByState(counts: SessionCounts, state: SessionState): number {
  return counts.byState.find((entry) => entry.state === state)?.count ?? 0;
}

/** Quante sessioni aspettano una decisione dell'utente. */
export function waitingCount(counts: SessionCounts): number {
  return WAITING_STATES.reduce((total, state) => total + countByState(counts, state), 0);
}

/** Le sessioni «di stato sconosciuto» (M1): osservate in una vita precedente
 * e non più seguite (AD-071). Non sono aperte: un adapter a hook le riporta
 * vive soltanto al prossimo evento. */
export function unobservedCount(counts: SessionCounts): number {
  return countByState(counts, "unknown");
}

/** Le sessioni aperte: quelle in corso, meno le non più osservate. */
export function openCount(counts: SessionCounts): number {
  return Math.max(0, counts.total - counts.ended - unobservedCount(counts));
}

/** L'identificativo di build del daemon (AD-072), corto: le prime otto cifre
 * dell'impronta. `null` senza identificativo. */
export function shortBuildId(buildId: string | null): string | null {
  return buildId === null ? null : buildId.slice(0, 8);
}

/** `a41c9e0733d2f810` diventa `a41c 9e07 33d2 f810`. */
export function groupHex(value: string): string {
  return value.replace(/(.{4})(?=.)/g, "$1 ");
}

/** Dove può agire un controller. Con `hub` nell'elenco non c'è bisogno di
 * contare: l'hub copre ogni progetto e ogni sessione. */
export type Scope = { hub: boolean; projects: number; sessions: number; more: number };

export function scopeOf(controller: ControllerEntry): Scope {
  let projects = 0;
  let sessions = 0;
  for (const destination of controller.destinations) {
    if (destination === "hub") {
      return { hub: true, projects: 0, sessions: 0, more: 0 };
    }
    if (destination.startsWith("project:")) {
      projects += 1;
    } else if (destination.startsWith("session:")) {
      sessions += 1;
    }
  }
  return {
    hub: false,
    projects,
    sessions,
    more: Math.max(0, controller.destinationCount - controller.destinations.length),
  };
}

/** La nota di un agente: i fallimenti di fila, poi il primo avvio o nessuno. */
export type AgentNote = { key: "failures" | "notStarted" | "firstStart" | "clean"; count: number };

export function agentNote(adapter: AdapterView): AgentNote {
  if (adapter.consecutiveFailures > 0) {
    return { key: "failures", count: adapter.consecutiveFailures };
  }
  // La generazione avanza a ogni avvio, anche fallito, ed è zero prima del
  // primo: uno è il primo avvio, in corso o concluso.
  if (adapter.generation === 0) {
    return { key: "notStarted", count: 0 };
  }
  if (adapter.generation === 1) {
    return { key: "firstStart", count: 0 };
  }
  return { key: "clean", count: 0 };
}

const TONES = 5;

/** Il tono della piastrella di un agente, stabile per nome. */
export function tileTone(name: string): number {
  let hash = 0;
  for (const character of name) {
    hash = (hash * 31 + (character.codePointAt(0) ?? 0)) % TONES;
  }
  return hash;
}

/** La lettera della piastrella: l'iniziale del nome dell'agente. */
export function tileInitial(name: string): string {
  return name.charAt(0).toUpperCase();
}

/** Prima connessione come data breve; l'anno solo quando non è quello corrente. */
export function formatFirstContact(
  milliseconds: number | null,
  locale: string,
  now: number = Date.now(),
): string {
  if (milliseconds === null) {
    return "";
  }
  const date = new Date(milliseconds);
  const sameYear = date.getFullYear() === new Date(now).getFullYear();
  const options: Intl.DateTimeFormatOptions = sameYear
    ? { month: "short", day: "numeric" }
    : { month: "short", day: "numeric", year: "numeric" };
  return new Intl.DateTimeFormat(locale, options).format(date);
}
