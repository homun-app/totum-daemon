// Fixture degli agenti per le prove: gli stessi documenti che il processo
// Rust invia alla webview, con dati inventati di prova.

import type { DaemonView } from "../daemon/types";
import type { AgentId, AgentRow } from "./types";

const DATA = "/Users/fabio/Library/Application Support/com.homun.totum/claude-marketplace";
const STATE = "/Users/fabio/Library/Application Support/Totum";
const CLAUDE = "/opt/homebrew/bin/claude";
const ADAPTERS = "/Applications/Totum.app/Contents/MacOS";

/** Claude Code trovato e non collegato: il plugin e la voce che si aggiungerebbero. */
export const claudeCode: AgentRow = {
  id: "claude-code",
  support: "supported",
  available: true,
  found: CLAUDE,
  configured: false,
  hook: null,
  connect: [
    { kind: "command", text: `${CLAUDE} plugin marketplace add "${DATA}" --json` },
    { kind: "command", text: `${CLAUDE} plugin install totum@totum-local --scope user --json` },
    { kind: "file", text: `${DATA}/.claude-plugin/marketplace.json` },
    { kind: "file", text: `${DATA}/totum/.claude-plugin/plugin.json` },
    { kind: "file", text: `${DATA}/totum/hooks/hooks.json` },
    { kind: "file", text: `${DATA}/totum/bin/totum-claude-hook` },
    { kind: "file", text: `${DATA}/totum/totum-hook.socket` },
    {
      kind: "adapter",
      text: `claude-code: ${ADAPTERS}/totum-adapter-claude-code --claude ${CLAUDE} --observe-root /Users/fabio --hook-socket ${STATE}/claude-hook.sock`,
    },
  ],
  disconnect: [],
};

/** ZCode trovato e non collegato: soltanto la voce. */
export const zcode: AgentRow = {
  id: "zcode",
  support: "supported",
  available: true,
  found: "/Applications/ZCode.app",
  configured: false,
  hook: null,
  connect: [
    {
      kind: "adapter",
      text: `zcode: ${ADAPTERS}/totum-adapter-zcode --node /Applications/ZCode.app/Contents/MacOS/ZCode --node-is-electron --zcode /Applications/ZCode.app/Contents/Resources/glm/zcode.cjs --observe-root /Users/fabio`,
    },
  ],
  disconnect: [],
};

/** Claude Code collegato: i comandi e la voce che si toglierebbero. */
export const connectedClaudeCode: AgentRow = {
  ...claudeCode,
  configured: true,
  disconnect: [
    { kind: "command", text: `${CLAUDE} plugin uninstall totum@totum-local --scope user --json` },
    { kind: "command", text: `${CLAUDE} plugin marketplace remove totum-local --json` },
    {
      kind: "removal",
      text: `claude-code: ${ADAPTERS}/totum-adapter-claude-code --claude ${CLAUDE} --observe-root /Users/fabio --hook-socket ${STATE}/claude-hook.sock`,
    },
  ],
};

/** ZCode collegato. */
export const connectedZCode: AgentRow = {
  ...zcode,
  configured: true,
  disconnect: [{ kind: "removal", text: zcode.connect[0]?.text ?? "" }],
};

/** Claude Code collegato con una copia dell'hook di una versione precedente
 * (DA7d): l'aggiornamento non l'ha rinfrescata. */
export const staleHook: AgentRow = {
  ...connectedClaudeCode,
  hook: { state: "stale", version: "0.1.0" },
};

/** Claude Code collegato con la copia dell'hook di questa versione. */
export const currentHook: AgentRow = {
  ...connectedClaudeCode,
  hook: { state: "current" },
};

/** Claude Code non installato su questo computer. */
export const missingClaudeCode: AgentRow = {
  ...claudeCode,
  found: null,
  connect: [],
};

/** Un connettore che questa build non porta. */
export const unavailable: AgentRow = {
  ...zcode,
  available: false,
  found: null,
  connect: [],
};

/** Le righe di una build senza i binari degli adapter. */
export const unavailableRows: AgentRow[] = [{ ...missingClaudeCode, available: false }, unavailable];

export function unsupported(id: AgentId, support: "notOnWindows" | "notOnSystem"): AgentRow {
  return {
    id,
    support,
    available: false,
    found: null,
    configured: false,
    connect: [],
    disconnect: [],
    hook: null,
  };
}

/** Il daemon in esecuzione con i due adapter, ciascuno nello stato dato. */
export function runningWith(adapters: {
  claudeCode?: "ready" | "starting" | ["backoff", number];
  zcode?: "ready" | "starting" | ["backoff", number];
}): DaemonView {
  const views = Object.entries(adapters).map(([name, state]) => ({
    name: name === "claudeCode" ? "claude-code" : "zcode",
    state: Array.isArray(state) ? state[0] : state,
    generation: 3,
    consecutiveFailures: Array.isArray(state) ? state[1] : 0,
  }));
  return {
    state: "running",
    hubVersion: "0.1.0",
    identity: { state: "present", fingerprint: "0011223344556677" },
    hub: { state: "running", adapters: views, sessions: { total: 0, ended: 0, byState: [] } },
    channel: { state: "off" },
    buildId: null,
  };
}
