// Fixture delle viste del daemon per le prove: gli stessi documenti che il
// processo Rust invia alla webview, con dati inventati di prova.

import type { ControllerEntry, DaemonView, HubView, SessionCounts } from "./types";

export const stopped: DaemonView = { state: "stopped" };

export const noSessions: SessionCounts = { total: 0, ended: 0, byState: [] };

export const waitingSessions: SessionCounts = {
  total: 6,
  ended: 1,
  byState: [
    { state: "approval", count: 1 },
    { state: "error", count: 1 },
    { state: "input", count: 1 },
    { state: "working", count: 2 },
  ],
};

export const hub = (sessions: SessionCounts = noSessions): HubView => ({
  state: "running",
  adapters: [
    { name: "reference", state: "ready", generation: 2, consecutiveFailures: 0 },
    { name: "codex", state: "backoff", generation: 5, consecutiveFailures: 3 },
    { name: "gemini", state: "starting", generation: 1, consecutiveFailures: 0 },
  ],
  sessions,
});

export type RunningView = Extract<DaemonView, { state: "running" }>;

export const running = (sessions: SessionCounts = noSessions): RunningView => ({
  state: "running",
  hubVersion: "0.1.0",
  identity: { state: "present", fingerprint: "0011223344556677" },
  hub: hub(sessions),
  channel: { state: "listening", port: 7777 },
  buildId: null,
});

export const activePhone: ControllerEntry = {
  controllerId: "1f2e3d4c5b6a79881f2e3d4c5b6a7988",
  name: "Fabio's iPhone",
  state: "active",
  maxClass: "medium",
  destinations: ["hub"],
  destinationCount: 1,
  kinds: ["approval", "input"],
  actions: [],
  fingerprint: "a41c9e0733d2f810",
  firstContactMs: Date.UTC(2026, 11, 12, 12),
  pendingExpiresAtMs: null,
  localTest: false,
};

/** Un telefono con i permessi predefiniti del foglio di pairing (AD-071). */
export const fullPhone: ControllerEntry = { ...activePhone, maxClass: "high", actions: ["startSession"] };

/** Una voce in attesa del telefono (AD-070): associata al commit della
 * cerimonia, non ancora presentatasi al canale. */
export const pendingPhone: ControllerEntry = {
  controllerId: "5b4c3d2e1f00a9b8c7d6e5f4a3b2c1d0",
  name: "Pixel 8",
  state: "pending",
  maxClass: "high",
  destinations: ["hub"],
  destinationCount: 1,
  kinds: ["approval", "input"],
  actions: ["startSession"],
  fingerprint: "0123456789abcdef",
  firstContactMs: null,
  pendingExpiresAtMs: Date.UTC(2026, 11, 22, 10, 28),
  localTest: false,
};

export const revokedPhone: ControllerEntry = {
  controllerId: "77be0c19a2f45d61ea77be0c19a2f4",
  name: "Old iPad",
  state: "revoked",
  maxClass: "low",
  destinations: ["project:proj-a"],
  destinationCount: 1,
  kinds: [],
  actions: [],
  fingerprint: "77be0c19a2f45d61",
  firstContactMs: Date.UTC(2026, 11, 3, 12),
  pendingExpiresAtMs: null,
  localTest: false,
};

export const localTest: ControllerEntry = {
  controllerId: "local-test",
  name: "Prova locale",
  state: "active",
  maxClass: "high",
  destinations: ["hub"],
  destinationCount: 1,
  kinds: ["approval", "input"],
  actions: [],
  fingerprint: null,
  firstContactMs: null,
  pendingExpiresAtMs: null,
  localTest: true,
};
