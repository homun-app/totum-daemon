// Dai due interruttori ai grant del contratto e viceversa, pure: la stessa
// regola di `permissions.rs` nel processo Rust, così il foglio manda ciò che
// l'elenco leggerebbe. Nessun testo qui: i testi vengono dai file di lingua.

import type { ControllerEntry } from "../daemon/types";
import type { PermissionChoice } from "./types";

/** Un insieme di grant sul filo: la stessa forma di `GrantSet` del contratto. */
export type GrantSet = {
  maxClass: "low" | "medium" | "high";
  destinations: string[];
  kinds: ("approval" | "input")[];
  actions: ("startSession")[];
};

/** Il valore predefinito del foglio di pairing: acceso e acceso. */
export const DEFAULT_CHOICE: PermissionChoice = { seeAndAnswer: true, startSessions: true };

/** Nessun permesso: spento e spento. */
export const NO_CHOICE: PermissionChoice = { seeAndAnswer: false, startSessions: false };

/** I grant che una scelta produce: la classe è sempre `high`, «See and
 * answer» dà `hub` con approvazioni e risposte, l'altro interruttore l'azione. */
export function grantsOf(choice: PermissionChoice): GrantSet {
  return {
    maxClass: "high",
    destinations: choice.seeAndAnswer ? ["hub"] : [],
    kinds: choice.seeAndAnswer ? ["approval", "input"] : [],
    actions: choice.startSessions ? ["startSession"] : [],
  };
}

/** Cambia il primo interruttore: spento, spegne anche il secondo — `startSession`
 * senza una destinazione non copre nessun progetto. */
export function withSeeAndAnswer(choice: PermissionChoice, on: boolean): PermissionChoice {
  return on ? { ...choice, seeAndAnswer: true } : NO_CHOICE;
}

/**
 * La scelta che corrisponde ai grant di una voce, e se i grant sono diversi da
 * quelli che la scelta produrrebbe — concessi dalla riga di comando, che il
 * controllo non sa rappresentare. È la stessa lettura di
 * `ControllerEntry::permission_choice` nel processo Rust.
 */
export function choiceOf(entry: ControllerEntry): { choice: PermissionChoice; custom: boolean } {
  const seeAndAnswer =
    entry.destinations.includes("hub") &&
    entry.kinds.includes("approval") &&
    entry.kinds.includes("input");
  const startSessions = entry.actions.length > 0;
  const choice: PermissionChoice = seeAndAnswer
    ? { seeAndAnswer: true, startSessions }
    : NO_CHOICE;
  const grants = grantsOf(choice);
  const custom =
    entry.maxClass !== grants.maxClass ||
    !sameSet(entry.destinations, grants.destinations) ||
    !sameSet(entry.kinds, grants.kinds) ||
    !sameSet(entry.actions, grants.actions);
  return { choice, custom };
}

function sameSet(first: readonly string[], second: readonly string[]): boolean {
  return first.length === second.length && first.every((item) => second.includes(item));
}
