// Fixture delle note di rilascio per le prove: gli stessi documenti che il
// processo Rust invia alla webview, con dati inventati di prova.

import type { ReleaseItem, ReleaseView, WhatsNewView } from "./types";

export const INSTALLED_AT_MS = Date.UTC(2026, 11, 19, 9, 12);

export const claudeCode: ReleaseItem = {
  kind: "integration",
  title: "Claude Code",
  text: "Totum installs its plugin in Claude Code, so your phone follows Claude Code sessions and can answer their requests.",
  agent: "claude-code",
};

export const zcode: ReleaseItem = {
  kind: "integration",
  title: "ZCode",
  text: "Totum enables the ZCode adapter, so your phone follows ZCode sessions and can answer its requests.",
  agent: "zcode",
};

/** Un'integrazione di uno strumento che Totum non sa ancora collegare: senza agente. */
export const opencode: ReleaseItem = {
  kind: "integration",
  title: "OpenCode",
  text: "Totum now supports OpenCode.",
  agent: null,
};

const pairing: ReleaseItem = {
  kind: "feature",
  title: "Pair a phone from the menu bar",
  text: "Scan a QR code from the popover and confirm the code on this computer.",
  agent: null,
};

const diagnostics: ReleaseItem = {
  kind: "feature",
  title: "Diagnostics you can share",
  text: "Health checks, the daemon's log and a report to attach to a problem.",
  agent: null,
};

const busyPort: ReleaseItem = {
  kind: "fix",
  title: "Clearer message when the phone port is busy",
  text: "The daemon says which port was in use.",
  agent: null,
};

const older: ReleaseItem = {
  kind: "fix",
  title: "Start at login after an update",
  text: "The login item follows the new bundle.",
  agent: null,
};

/** La versione 0.1.0 con tutte le sue voci. */
const first: ReleaseView = {
  version: "0.1.0",
  date: "2026-12-19",
  items: [claudeCode, zcode, pairing, diagnostics, busyPort],
};

/** Alla prima esecuzione, o con la pagina già vista: il riassunto della
 * versione installata e le sue schede. */
export const firstRun: WhatsNewView = {
  appVersion: "0.1.0",
  installedAtMs: INSTALLED_AT_MS,
  previousVersion: null,
  counts: { integrations: 2, features: 2, fixes: 1 },
  summary: "Totum on the desktop: an app in the menu bar that keeps your phone in touch with the coding agents on this computer.",
  cards: [claudeCode, zcode, pairing, diagnostics],
  installed: first,
  earlier: [],
};

/** Dopo un aggiornamento: si conta dalla versione vista la volta prima e
 * compaiono le versioni precedenti. */
export const afterUpdate: WhatsNewView = {
  appVersion: "0.2.0",
  installedAtMs: INSTALLED_AT_MS + 86_400_000,
  previousVersion: "0.1.0",
  counts: { integrations: 1, features: 1, fixes: 2 },
  summary: null,
  cards: [opencode, pairing],
  installed: { version: "0.2.0", date: "2026-12-24", items: [opencode, pairing, older] },
  earlier: [first, { version: "0.0.9", date: "2026-12-01", items: [older] }],
};

/** La versione installata non ha note: la pagina lo dice, e restano le precedenti. */
export const withoutNotes: WhatsNewView = {
  appVersion: "0.3.0",
  installedAtMs: null,
  previousVersion: null,
  counts: { integrations: 0, features: 0, fixes: 0 },
  summary: null,
  cards: [],
  installed: null,
  earlier: [first],
};
