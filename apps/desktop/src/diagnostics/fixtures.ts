// Fixture della diagnostica per le prove: gli stessi documenti che il
// processo Rust invia alla webview, con dati inventati di prova.

import type { DaemonView } from "../daemon/types";
import type { Checks, DiagnosticsView, LogRecordView, LogView } from "./types";

/** Tutto in ordine: il daemon risponde, i due adapter sono pronti. */
export const healthyChecks: Checks = {
  daemon: { status: "ok", detail: { state: "running" } },
  adminChannel: { status: "ok", detail: { state: "reachable" } },
  stateFolder: { status: "ok", detail: { state: "ownerOnly" } },
  phoneChannel: { status: "ok", detail: { state: "listening", port: 7777 } },
  agents: { status: "ok", detail: { state: "count", ready: 2, total: 2, retrying: 0 } },
  login: { status: "ok", detail: { state: "on" } },
};

/** Un adapter aspetta un nuovo tentativo. */
export const waitingChecks: Checks = {
  ...healthyChecks,
  agents: { status: "warning", detail: { state: "count", ready: 1, total: 2, retrying: 1 } },
};

/** Il daemon è fermo: i controlli che dipendono da lui non si fanno. */
export const stoppedChecks: Checks = {
  daemon: { status: "warning", detail: { state: "stopped" } },
  adminChannel: { status: "note", detail: { state: "daemonStopped" } },
  stateFolder: { status: "ok", detail: { state: "ownerOnly" } },
  phoneChannel: { status: "note", detail: { state: "configured", port: 7777 } },
  agents: { status: "note", detail: { state: "notRunning" } },
  login: { status: "note", detail: { state: "off" } },
};

/** L'ultimo avvio non è riuscito. */
export const wontStartChecks: Checks = {
  ...stoppedChecks,
  daemon: { status: "failure", detail: { state: "wontStart", kind: "exitedBeforeReady" } },
};

/** Le protezioni della cartella di stato sono sbagliate. */
export const protectionsChecks: Checks = {
  ...stoppedChecks,
  stateFolder: { status: "failure", detail: { state: "wrongProtections" } },
};

/** L'endpoint c'è ma non risponde. */
export const errorChecks: Checks = {
  daemon: { status: "failure", detail: { state: "error", kind: "timeout" } },
  adminChannel: { status: "failure", detail: { state: "unreachable", kind: "timeout" } },
  stateFolder: { status: "failure", detail: { state: "unreadable", kind: "platform" } },
  phoneChannel: { status: "note", detail: { state: "off" } },
  agents: { status: "note", detail: { state: "notRunning" } },
  login: { status: "failure", detail: { state: "unreadable", kind: "autostart" } },
};

/** Un arresto inatteso di cui il log sa il motivo. */
export const journalStop = { atMs: Date.UTC(2026, 11, 17, 17, 2), cause: "journal" } as const;

/** La vista della pagina con i controlli dati e il problema in evidenza che
 * ne segue, come lo compone il processo. */
export function diagnostics(
  checks: Checks = waitingChecks,
  overrides: Partial<DiagnosticsView> = {},
): DiagnosticsView {
  const headline: DiagnosticsView["headline"] =
    checks.stateFolder.detail.state === "wrongProtections"
      ? { problem: "stateProtections" }
      : checks.daemon.detail.state === "wontStart"
        ? { problem: "daemonWontStart", kind: "exitedBeforeReady" }
        : checks.daemon.detail.state === "error"
          ? { problem: "daemonError", kind: "timeout" }
          : checks.daemon.detail.state === "stopped" || checks.daemon.detail.state === "notSetUp"
            ? { problem: "daemonStopped" }
            : checks.agents.detail.state === "count" && checks.agents.detail.ready < checks.agents.detail.total
              ? { problem: "agentBackoff", retrying: checks.agents.detail.retrying }
              : { problem: "none" };
  return {
    checkedAtMs: Date.UTC(2026, 11, 18, 16, 21),
    appVersion: "0.1.0",
    daemonVersion: checks.daemon.detail.state === "running" ? "0.1.0" : null,
    system: { os: "macos", arch: "aarch64" },
    checks,
    headline,
    adapters:
      checks.agents.detail.state === "count"
        ? checks.agents.detail.total === 2
          ? [
              { name: "claude-code", state: "ready", consecutiveFailures: 0 },
              { name: "zcode", state: checks.agents.detail.retrying > 0 ? "backoff" : "ready", consecutiveFailures: checks.agents.detail.retrying > 0 ? 3 : 0 },
            ]
          : []
        : [],
    logAvailable: true,
    unexpectedStop: { ...journalStop },
    ...overrides,
  };
}

/** Il daemon fermo, per «Start daemon». */
export const stopped: DaemonView = { state: "stopped" };

/** Gli ultimi record, dal più vecchio al più recente, come nella bozza. */
export const records: LogRecordView[] = [
  { timestampMs: Date.UTC(2026, 11, 18, 15, 47, 9), level: "info", code: "pairing.confirmed", controller: "0123456789abcdef0123456789abcdef" },
  { timestampMs: Date.UTC(2026, 11, 18, 16, 2, 11), level: "info", code: "controller.connected", controller: "1f2e3d4c5b6a79881f2e3d4c5b6a7988" },
  { timestampMs: Date.UTC(2026, 11, 18, 16, 17, 30), level: "warn", code: "adapter.backoff", adapter: "zcode" },
  { timestampMs: Date.UTC(2026, 11, 18, 16, 20, 41), level: "error", code: "channel.bind_failed" },
  { timestampMs: Date.UTC(2026, 11, 18, 16, 20, 42), level: "info", code: "daemon.started" },
];

export function log(overrides: Partial<LogView> = {}): LogView {
  return { available: true, records, truncated: false, fromDaemon: true, ...overrides };
}
