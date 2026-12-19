// I riassunti che l'interfaccia trae dai dati del daemon: che cosa può fare un
// telefono e come sta un agente. Sono funzioni pure del dato e della lingua.

import type { TFunction } from "i18next";
import type { AgentDetail } from "../agents/format";
import type { AdapterView, ControllerEntry } from "../daemon/types";
import { agentNote, scopeOf } from "../daemon/format";

/** Che cosa può decidere un telefono (`headline`), dove (`place`) e quali
 * richieste (`kinds`). */
export type PermissionParts = { headline: string; place: string; kinds: string };

export function permissionParts(controller: ControllerEntry, t: TFunction): PermissionParts {
  const scope = scopeOf(controller);
  const reachable = scope.hub || scope.projects > 0 || scope.sessions > 0 || scope.more > 0;
  if (!reachable) {
    return { headline: t("permissions.none"), place: "", kinds: "" };
  }
  const places: string[] = [];
  if (scope.hub) {
    places.push(t("permissions.scope.hub"));
  }
  if (scope.projects > 0) {
    places.push(t("permissions.scope.projects", { count: scope.projects }));
  }
  if (scope.sessions > 0) {
    places.push(t("permissions.scope.sessions", { count: scope.sessions }));
  }
  if (scope.more > 0) {
    places.push(t("permissions.scope.more", { count: scope.more }));
  }
  const place = places.join(", ");
  if (controller.kinds.length === 0) {
    return { headline: t("permissions.viewOnly"), place, kinds: "" };
  }
  const kinds = [...controller.kinds]
    .sort()
    .map((kind) => t(`permissions.kinds.${kind}`))
    .join(", ");
  const risk = t(`risk.${controller.maxClass}`);
  // `maxClass` è la classe massima che il telefono può decidere: vale per le
  // approvazioni e per le risposte.
  const headline = controller.kinds.includes("approval")
    ? t("permissions.approve", { class: risk })
    : t("permissions.reply", { class: risk });
  return { headline, place, kinds };
}

/** Le due righe della tabella: che cosa, dove e — da N6 — se può avviare
 * sessioni, che è un'azione concessa e non una richiesta decidibile. */
export function tablePermissions(
  controller: ControllerEntry,
  t: TFunction,
): { headline: string; detail: string } {
  const parts = permissionParts(controller, t);
  const starting = controller.actions.includes("startSession") ? t("permissions.startSessions") : "";
  return {
    headline: parts.headline,
    detail: [parts.place, parts.kinds, starting].filter(Boolean).join(" · "),
  };
}

/** Una riga sola per il popover: «Approves up to medium risk · whole hub». */
export function shortPermissions(controller: ControllerEntry, t: TFunction): string {
  const parts = permissionParts(controller, t);
  const place = parts.place || parts.kinds;
  if (place === "") {
    return parts.headline;
  }
  return `${parts.headline} · ${place.charAt(0).toLocaleLowerCase()}${place.slice(1)}`;
}

/** Il nome di un adapter come lo mostra l'interfaccia: quello dell'agente che
 * Totum sa collegare, com'è nella pagina Agents; un adapter abilitato in
 * `adapters.json` in altro modo resta col nome della voce. */
export function agentName(name: string, t: TFunction): string {
  return name === "claude-code" || name === "zcode" ? t(`agentsPage.names.${name}`) : name;
}

export function agentStatus(adapter: AdapterView, t: TFunction): string {
  if (adapter.state === "ready") {
    return t("agents.state.ready");
  }
  if (adapter.state === "backoff") {
    // Dopo una perdita, senza fallimenti di fila, si sa soltanto che attende.
    return adapter.consecutiveFailures > 0
      ? t("agents.retrying", { count: adapter.consecutiveFailures })
      : t("agents.state.backoff");
  }
  return t("agents.state.starting");
}

export function agentNoteText(adapter: AdapterView, t: TFunction): string {
  const note = agentNote(adapter);
  switch (note.key) {
    case "failures":
      return t("agents.note.failures", { count: note.count });
    case "notStarted":
      return t("agents.note.notStarted");
    case "firstStart":
      return t("agents.note.firstStart");
    default:
      return t("agents.note.clean");
  }
}

/** Il dettaglio della riga di un agente nella pagina Agents (DA4b): ciò che
 * si sa dello strumento e dell'adapter, non di più. */
export function agentDetailText(detail: AgentDetail, t: TFunction): string {
  if (detail.key === "failures") {
    return t("agents.note.failures", { count: detail.failures });
  }
  return t(`agentsPage.detail.${detail.key}`);
}
