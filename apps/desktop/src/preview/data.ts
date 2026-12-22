// I dati di prova dell'anteprima: le viste che il processo Rust vero manderebbe
// alla webview, con valori inventati come nelle fixture delle prove e scelti
// somiglianti a quelli della bozza grafica (due telefoni attivi e uno
// revocato, tre agenti, sessioni in ogni stato).

import { connectedClaudeCode, zcode } from "../agents/fixtures";
import type { AgentRow } from "../agents/types";
import { on as autostartOn } from "../autostart/fixtures";
import { activePhone, revokedPhone } from "../daemon/fixtures";
import type { AdapterView, ControllerEntry, ControllerList, DaemonView, SessionCounts } from "../daemon/types";

export const stopped: DaemonView = { state: "stopped" };

/** Le sessioni della bozza: tre al lavoro, una con approvazione, una domanda,
 * un errore e una conclusa. */
export const sessions: SessionCounts = {
  total: 7,
  ended: 1,
  byState: [
    { state: "working", count: 3 },
    { state: "approval", count: 1 },
    { state: "input", count: 1 },
    { state: "error", count: 1 },
  ],
};

export type Running = Extract<DaemonView, { state: "running" }>;

/** Gli adapter della bozza, come li riporta il riepilogo dell'hub. */
export const adapters: AdapterView[] = [
  { name: "claude-code", state: "ready", generation: 2, consecutiveFailures: 0 },
  { name: "codex", state: "backoff", generation: 5, consecutiveFailures: 3 },
  { name: "gemini-cli", state: "starting", generation: 1, consecutiveFailures: 0 },
];

/** Il daemon in esecuzione, con gli adapter dati e il canale in ascolto. */
export function running(list: AdapterView[] = adapters, counts: SessionCounts = sessions): Running {
  return {
    state: "running",
    hubVersion: "0.1.0",
    identity: { state: "present", fingerprint: "0011223344556677" },
    hub: { state: "running", adapters: list, sessions: counts },
    channel: { state: "listening", port: 7777 },
    buildId: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
  };
}

const now = Date.now();
const DAY = 86_400_000;

/** Il telefono principale della bozza: approva fino al rischio medio. */
export const iphone: ControllerEntry = {
  ...activePhone,
  firstContactMs: now - 7 * DAY,
};

/** Un telefono che vede le sessioni e basta. */
export const pixel: ControllerEntry = {
  controllerId: "0123456789abcdef0123456789abcdef",
  name: "Pixel 8",
  state: "active",
  maxClass: "low",
  destinations: ["hub"],
  destinationCount: 1,
  kinds: [],
  actions: [],
  fingerprint: "0123456789abcdef",
  firstContactMs: now - 3_600_000,
  pendingExpiresAtMs: null,
  localTest: false,
};

/** I telefoni della bozza: due attivi e uno revocato. */
export const phones: ControllerList = {
  grantRevision: 3,
  controllers: [iphone, pixel, { ...revokedPhone, firstContactMs: now - 16 * DAY }],
  truncated: false,
};

/** Le righe degli agenti con Claude Code collegato e ZCode solamente trovato. */
export const agentRows: AgentRow[] = [{ ...connectedClaudeCode, hook: { state: "current" } }, zcode];

export { autostartOn };
