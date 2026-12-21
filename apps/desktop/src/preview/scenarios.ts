// Gli scenari dell'anteprima: uno per pagina e stato, ciascuno con i dati che
// il processo Rust finto risponde e con le azioni — un clic, un evento — che
// portano la finestra nello stato da guardare. I nomi sono quelli dell'URL
// (`preview.html?scenario=<nome>`); le dimensioni sono quelle della bozza
// grafica, e accanto quelle della finestra vera (`tauri.conf.json`).

import { emit } from "@tauri-apps/api/event";
import type { AgentRow } from "../agents/types";
import { claudeCode, connectedClaudeCode, missingClaudeCode, zcode } from "../agents/fixtures";
import type { AutostartView } from "../autostart/types";
import { bundled } from "../autostart/fixtures";
import type { CommandError, ControllerList, DaemonView } from "../daemon/types";
import { noSessions } from "../daemon/fixtures";
import type { DiagnosticsView, LogView } from "../diagnostics/types";
import {
  diagnostics as diagnosticsView,
  healthyChecks,
  log as logView,
  stoppedChecks,
  waitingChecks,
  wontStartChecks,
} from "../diagnostics/fixtures";
import type { NotificationPermission } from "../notifications/types";
import type { Page } from "../navigation";
import { pairingId, pending as pendingPhone } from "../pairing/fixtures";
import type { PairingOpenedView, PairingView } from "../pairing/types";
import type { PickedProject, ProjectsView } from "../projects/types";
import { empty as noProjects, inside, outside, pickedOutside } from "../projects/fixtures";
import type { ChannelConfig, SettingsView } from "../settings/types";
import { initial as initialSettings } from "../settings/fixtures";
import type { ReleaseItem, WhatsNewView } from "../whatsnew/types";
import { firstRun } from "../whatsnew/fixtures";
import type { UninstallPlan, UninstallProgress } from "../uninstall/types";
import { completed as uninstallDone, pending as uninstallPending, plan as uninstallPlan } from "../uninstall/fixtures";
import type { UpdateView } from "../updates/types";
import { available, downloading, idle, ready } from "../updates/fixtures";
import en from "../i18n/locales/en.json";
import it from "../i18n/locales/it.json";
import qrSvg from "./pairing-qr.svg?raw";
import { adapters, agentRows, autostartOn as loginOn, iphone, phones, running, stopped } from "./data";

export type WindowName = "popover" | "connections" | "pairing" | "welcome";

/** Ciò che il processo finto risponde: i campi assenti hanno il valore di una
 * finestra appena aperta su un computer senza nulla. */
export type Data = {
  daemon?: DaemonView;
  controllers?: ControllerList;
  page?: Page;
  channel?: ChannelConfig;
  agents?: AgentRow[];
  autostart?: AutostartView;
  permission?: NotificationPermission;
  /** `null`: il processo non ha ancora risposto. */
  update?: UpdateView | null;
  diagnostics?: DiagnosticsView | null;
  log?: LogView;
  whatsNew?: WhatsNewView | null;
  projects?: ProjectsView;
  picked?: PickedProject | null;
  uninstallPlan?: UninstallPlan;
  uninstallProgress?: UninstallProgress;
  /** La finestra di pairing, quando la pagina la ritrova già aperta. */
  pairingVisible?: boolean;
  pairingStatus?: PairingView | null;
  /** La pagina «What's new» aspetta di essere vista: il puntino nella barra. */
  unseen?: boolean;
  /** I comandi che il processo finto rifiuta, con il loro errore. */
  rejects?: Record<string, CommandError>;
};

export type Size = { width: number; height: number | "auto" };

export type Scenario = {
  name: string;
  /** Ciò che lo scenario mostra, in una riga. */
  title: string;
  window: WindowName;
  /** Le dimensioni della finestra nella bozza grafica. */
  size: Size;
  lang: "en" | "it";
  theme: "light" | "dark";
  data: Data;
  /** Le azioni, in ordine, dopo il montaggio. */
  after?: (tools: Tools) => Promise<void>;
};

export type Tools = {
  /** Preme il pulsante, il collegamento o l'interruttore con quel testo — o
   * l'elemento che soddisfa il selettore, se comincia con `#`, `.` o `[`. */
  click: (target: string, nth?: number) => Promise<void>;
  /** Un evento del processo, come arriverebbe dal thread che lo osserva. */
  emit: (event: string, payload: unknown) => Promise<void>;
  wait: (ms: number) => Promise<void>;
};

export function tools(): Tools {
  const wait = (ms: number) => new Promise<void>((resolve) => window.setTimeout(resolve, ms));
  return {
    wait,
    emit: async (event, payload) => {
      // La finestra apre il pairing e poi ne ascolta lo stato: un evento
      // troppo presto arriverebbe prima dell'ascolto, o ne sarebbe coperto.
      await wait(700);
      await emit(event, payload);
      await wait(120);
    },
    click: async (target, nth = 0) => {
      await wait(120);
      const found = find(target, nth);
      if (found === undefined) {
        throw new Error(`anteprima: «${target}» non trovato`);
      }
      (found as HTMLElement).click();
      await wait(120);
    },
  };
}

/** I testi con cui un pulsante si chiama nelle lingue del pacchetto: lo
 * scenario scrive quello inglese, e con `lang=it` vale la traduzione. */
function labels(target: string): string[] {
  const texts = new Set([target]);
  const pairs: [unknown, unknown][] = [[en, it], [it, en]];
  const walk = (from: unknown, to: unknown): void => {
    if (typeof from !== "object" || from === null || typeof to !== "object" || to === null) {
      return;
    }
    for (const [key, value] of Object.entries(from)) {
      const other = (to as Record<string, unknown>)[key];
      if (typeof value === "string") {
        if (value === target && typeof other === "string") {
          texts.add(other);
        }
      } else {
        walk(value, other);
      }
    }
  };
  for (const [from, to] of pairs) {
    walk(from, to);
  }
  return [...texts];
}

function find(target: string, nth: number): Element | undefined {
  const selector = /^[#.[]/.test(target);
  const candidates = selector
    ? [...document.querySelectorAll(target)]
    : [...document.querySelectorAll("button, a, label, summary, [role='switch'], [role='radio']")].filter(
        (node) =>
          labels(target).includes((node.textContent ?? "").trim()) ||
          (node instanceof HTMLElement && labels(target).includes(node.ariaLabel ?? "")) ||
          labels(target).includes(node.getAttribute("aria-label") ?? ""),
      );
  return candidates.filter((node) => node.getClientRects().length > 0)[nth];
}

/** Il processo Rust finto: risponde ai comandi con i dati dello scenario e
 * ricorda ciò che l'utente ha cambiato, come le preferenze. */
export function backendOf(scenario: Scenario): (command: string, args?: Record<string, unknown>) => unknown {
  const data = scenario.data;
  // L'aspetto segue il sistema, come nella bozza, salvo `appearance` nell'URL.
  const appearance = new URLSearchParams(window.location.search).get("appearance");
  const settings: SettingsView = {
    ...initialSettings,
    language: scenario.lang,
    appearance: appearance === "light" || appearance === "dark" ? appearance : "system",
    effectiveLanguage: scenario.lang,
    systemLanguages: [scenario.lang],
    onboarding: "done",
    whatsNewUnseen: data.unseen ?? false,
  };
  const controllers = () => data.controllers ?? { grantRevision: 0, controllers: [], truncated: false };
  return (command, args = {}) => {
    const rejection = data.rejects?.[command];
    if (rejection !== undefined) {
      throw rejection;
    }
    switch (command) {
      case "settings_get":
        return settings;
      case "settings_set":
        Object.assign(settings, args.patch);
        return settings;
      case "daemon_status":
        return data.daemon ?? stopped;
      case "daemon_start":
      case "daemon_restart":
        data.daemon = running();
        return data.daemon;
      case "daemon_stop":
        data.daemon = stopped;
        return data.daemon;
      case "list_controllers":
        return controllers();
      case "revoke_controller": {
        const list = controllers();
        const controllerId = String(args.controllerId);
        data.controllers = {
          ...list,
          grantRevision: list.grantRevision + 1,
          controllers: list.controllers.map((phone) =>
            phone.controllerId === controllerId ? { ...phone, state: "revoked" as const } : phone,
          ),
        };
        return { controllerId, changed: true, grantRevision: list.grantRevision + 1 };
      }
      case "current_page":
        return data.page ?? "connections";
      case "channel_config":
        return data.channel ?? { enabled: true, port: 7777 };
      case "set_channel": {
        // Il percorso di DA4: il canale cambia e il daemon riparte con quello
        // nuovo in ascolto.
        const channel = args.enabled === true ? { state: "listening" as const, port: 7777 } : { state: "off" as const };
        data.channel = { enabled: args.enabled === true, port: 7777 };
        data.daemon = { ...(data.daemon?.state === "running" ? data.daemon : running()), channel };
        return data.daemon;
      }
      case "agents_scan":
        return { agents: data.agents ?? [] };
      case "agents_connect":
      case "agents_disconnect":
        return data.daemon ?? running();
      case "autostart_status":
        return data.autostart ?? loginOn;
      case "autostart_set":
        return { ...(data.autostart ?? loginOn), enabled: args.enabled === true, partial: false };
      case "notification_permission":
        return data.permission ?? "notDetermined";
      case "notification_request":
        return "authorized";
      case "update_status":
        if (data.update === undefined) {
          return null;
        }
        return data.update;
      case "update_check":
        return available;
      case "update_download":
        return ready();
      case "update_install":
        return ready();
      case "diagnostics_view":
        return data.diagnostics ?? null;
      case "diagnostics_log":
        return data.log ?? logView({ available: false, records: [] });
      case "whats_new_view":
        return data.whatsNew ?? null;
      case "whats_new_seen":
        settings.whatsNewUnseen = false;
        return null;
      case "projects_list":
        return data.projects ?? noProjects;
      case "projects_pick_folder":
        return data.picked ?? null;
      case "projects_add":
      case "projects_remove":
        return data.daemon ?? running();
      case "uninstall_plan":
        return data.uninstallPlan ?? uninstallPlan;
      case "uninstall_run":
        return data.uninstallProgress ?? uninstallPending;
      case "pairing_window_visible":
        return data.pairingVisible ?? false;
      case "pairing_status":
        return data.pairingStatus ?? null;
      case "pairing_open":
        return {
          pairingId,
          qrSvg,
          shortCode: "482913",
          expiresAtMs: Date.now() + 87_000,
          channelPort: 7777,
        } satisfies PairingOpenedView;
      case "pairing_confirm":
        return { accepted: args.accepted === true, reason: null };
      default:
        // Aprire una finestra, uscire, copiare, mostrare nel Finder: fatto.
        return null;
    }
  };
}

/* --- i dati di alcuni scenari -------------------------------------------- */

const NOW = Date.now();

/** Il benvenuto con il daemon già avviato: il secondo passo dice «Done». */
const setupAgents: AgentRow[] = [claudeCode, zcode];

const waitingAgents: AgentRow[] = [
  { ...connectedClaudeCode, hook: { state: "current" } },
  { ...zcode, found: null },
];
const waitingView = running(
  [
    { name: "claude-code", state: "backoff", generation: 4, consecutiveFailures: 3 },
    { name: "zcode", state: "ready", generation: 2, consecutiveFailures: 0 },
  ],
  noSessions,
);
const zcodeRows: AgentRow[] = [{ ...connectedClaudeCode, hook: { state: "current" } }, zcode];

const integrations: ReleaseItem[] = [
  {
    kind: "integration",
    title: "ZCode",
    text: "Totum now supports ZCode, and it's installed here. Connect it to see its sessions on your phone.",
    agent: "zcode",
  },
  { kind: "integration", title: "OpenCode", text: "Totum now supports OpenCode.", agent: null },
];
const features: ReleaseItem[] = firstRun.cards.filter((card) => card.kind === "feature");

const notes: WhatsNewView = {
  appVersion: "0.2.0",
  installedAtMs: NOW - 3_600_000,
  previousVersion: "0.1.0",
  counts: { integrations: 2, features: 2, fixes: 0 },
  summary: null,
  cards: [...integrations, ...features],
  installed: { version: "0.2.0", date: "2026-12-19", items: firstRun.installed?.items ?? [] },
  earlier: [],
};

const logSix: LogView = logView({
  records: [
    { timestampMs: NOW - 5_400_000, level: "info", code: "pairing.confirmed", controller: "0123456789abcdef0123456789abcdef" },
    { timestampMs: NOW - 4_500_000, level: "info", code: "controller.connected", controller: "1f2e3d4c5b6a79881f2e3d4c5b6a7988" },
    { timestampMs: NOW - 3_600_000, level: "warn", code: "adapter.backoff", adapter: "claude-code" },
    { timestampMs: NOW - 3_540_000, level: "warn", code: "adapter.backoff", adapter: "claude-code" },
    { timestampMs: NOW - 2_700_000, level: "info", code: "daemon.started" },
    { timestampMs: NOW - 2_640_000, level: "error", code: "channel.bind_failed" },
  ],
});

const awaiting: PairingView = {
  state: "awaitingConfirmation",
  pairingId,
  expiresAtMs: NOW + 58_000,
  pending: pendingPhone,
};

const projects: ProjectsView = { projects: [inside, outside], limit: 64 };

const bundledMac: AutostartView = bundled;

const sizes = {
  popover: { width: 380, height: 616 } as Size,
  connections: { width: 1220, height: 840 } as Size,
  pairing: { width: 466, height: 598 } as Size,
  welcome: { width: 466, height: 558 } as Size,
};

const emptySessions = noSessions;

export const SCENARIOS: Scenario[] = [
  /* --- popover ------------------------------------------------------------ */
  {
    name: "popover",
    title: "Popover: in esecuzione, sessioni che aspettano, aggiornamento pronto",
    window: "popover",
    size: sizes.popover,
    lang: "en",
    theme: "dark",
    data: { daemon: running(), controllers: phones, update: ready(), unseen: true },
  },
  {
    name: "popover-quiet",
    title: "Popover: in esecuzione, nulla in attesa",
    window: "popover",
    size: sizes.popover,
    lang: "en",
    theme: "dark",
    data: {
      daemon: running([adapters[0] ?? adapters[1]!], emptySessions),
      controllers: { grantRevision: 1, controllers: [iphone], truncated: false },
    },
  },
  {
    name: "popover-stopped",
    title: "Popover: daemon fermo",
    window: "popover",
    size: sizes.popover,
    lang: "en",
    theme: "dark",
    data: { daemon: stopped, controllers: phones },
  },
  {
    name: "popover-error",
    title: "Popover: senza radice di stato",
    window: "popover",
    size: sizes.popover,
    lang: "en",
    theme: "dark",
    data: { daemon: { state: "error", kind: "stateAbsent", message: "" } },
  },
  {
    name: "popover-starting",
    title: "Popover: avvio in corso",
    window: "popover",
    size: sizes.popover,
    lang: "en",
    theme: "dark",
    data: { daemon: { state: "starting" } },
  },
  {
    name: "popover-light",
    title: "Popover: tema chiaro",
    window: "popover",
    size: sizes.popover,
    lang: "en",
    theme: "light",
    data: { daemon: running(), controllers: phones, update: ready() },
  },

  /* --- Connections -------------------------------------------------------- */
  {
    name: "connections",
    title: "Connections: tutto in esecuzione",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { daemon: running(), controllers: phones, agents: agentRows, unseen: true },
  },
  {
    name: "connections-revoke",
    title: "Connections: la conferma della revoca",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { daemon: running(), controllers: phones, agents: agentRows, unseen: true },
    after: async (t) => {
      await t.click("Revoke", 1);
    },
  },
  {
    name: "connections-stop",
    title: "Connections: la conferma dell'arresto",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { daemon: running(), controllers: phones, agents: agentRows },
    after: async (t) => {
      await t.click("Stop daemon");
    },
  },
  {
    name: "connections-start-sessions",
    title: "Connections: l'avvio delle sessioni concesso a un telefono",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { daemon: running(), controllers: phones, agents: agentRows },
    after: async (t) => {
      await t.click("Allow starting sessions…");
    },
  },
  {
    name: "connections-stopped",
    title: "Connections: daemon fermo",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { daemon: stopped, agents: agentRows, unseen: true },
  },
  {
    name: "connections-empty",
    title: "Connections: nessun telefono, una sola sessione",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: {
      daemon: running([adapters[0]!], { total: 1, ended: 0, byState: [{ state: "working", count: 1 }] }),
      agents: agentRows,
      unseen: true,
    },
  },
  {
    name: "connections-light",
    title: "Connections: tema chiaro",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "light",
    data: { daemon: running(), controllers: phones, agents: agentRows, unseen: true },
  },

  /* --- Agents ------------------------------------------------------------- */
  {
    name: "agents",
    title: "Agents: Claude Code collegato, ZCode da collegare",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: {
      page: "agents",
      daemon: running([adapters[0]!], emptySessions),
      agents: agentRows,
      unseen: true,
    },
  },
  {
    name: "agents-connect",
    title: "Agents: il foglio «Connect ZCode»",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { page: "agents", daemon: running([adapters[0]!], emptySessions), agents: agentRows },
    after: async (t) => {
      await t.click("Connect…");
    },
  },
  {
    name: "agents-connect-exact",
    title: "Agents: il foglio con le modifiche esatte",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { page: "agents", daemon: running([adapters[0]!], emptySessions), agents: agentRows },
    after: async (t) => {
      await t.click("Connect…");
      await t.click("Show the exact changes");
    },
  },
  {
    name: "agents-disconnect",
    title: "Agents: il foglio di scollegamento",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { page: "agents", daemon: running([adapters[0]!], emptySessions), agents: agentRows },
    after: async (t) => {
      await t.click("Disconnect");
    },
  },
  {
    name: "agents-waiting",
    title: "Agents: un agente aspetta di riprovare, l'altro non è installato",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { page: "agents", daemon: waitingView, agents: waitingAgents, unseen: true },
  },
  {
    name: "agents-starting",
    title: "Agents: ZCode collegato e in avvio",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: {
      page: "agents",
      daemon: running(
        [
          { name: "claude-code", state: "ready", generation: 2, consecutiveFailures: 0 },
          { name: "zcode", state: "starting", generation: 1, consecutiveFailures: 0 },
        ],
        emptySessions,
      ),
      agents: zcodeRows.map((row) => (row.id === "zcode" ? { ...row, configured: true } : row)),
      unseen: true,
    },
  },
  {
    name: "agents-stopped",
    title: "Agents: daemon fermo",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { page: "agents", daemon: stopped, agents: agentRows, unseen: true },
  },
  {
    name: "agents-missing",
    title: "Agents: nessuno strumento sul computer",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { page: "agents", daemon: stopped, agents: [missingClaudeCode, { ...zcode, found: null }] },
  },

  /* --- Projects ----------------------------------------------------------- */
  {
    name: "projects",
    title: "Projects: l'elenco con un avviso",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { page: "projects", daemon: running(), projects, unseen: true },
  },
  {
    name: "projects-empty",
    title: "Projects: elenco vuoto",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { page: "projects", daemon: running(), unseen: true },
  },
  {
    name: "projects-add",
    title: "Projects: il foglio dell'aggiunta",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { page: "projects", daemon: running(), projects, picked: pickedOutside },
    after: async (t) => {
      await t.click("Add…");
    },
  },

  /* --- What's new --------------------------------------------------------- */
  {
    name: "whats-new",
    title: "What's new: dopo un aggiornamento",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: {
      page: "whatsNew",
      daemon: running([adapters[0]!], emptySessions),
      agents: agentRows,
      whatsNew: notes,
      unseen: false,
    },
  },
  {
    name: "whats-new-first",
    title: "What's new: alla prima esecuzione",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: {
      page: "whatsNew",
      daemon: running([adapters[0]!], emptySessions),
      agents: agentRows,
      whatsNew: firstRun,
    },
  },

  /* --- Diagnostics -------------------------------------------------------- */
  {
    name: "diagnostics",
    title: "Diagnostics: un agente aspetta di riprovare",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: {
      page: "diagnostics",
      daemon: waitingView,
      agents: waitingAgents,
      diagnostics: diagnosticsView(waitingChecks),
      log: logSix,
      unseen: true,
    },
  },
  {
    name: "diagnostics-error",
    title: "Diagnostics: il daemon non è partito",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: {
      page: "diagnostics",
      daemon: stopped,
      diagnostics: diagnosticsView(wontStartChecks, { unexpectedStop: null }),
      log: logSix,
      unseen: true,
    },
  },
  {
    name: "diagnostics-healthy",
    title: "Diagnostics: tutto in ordine",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: {
      page: "diagnostics",
      daemon: running(),
      diagnostics: diagnosticsView(healthyChecks, { unexpectedStop: null }),
      log: logSix,
      unseen: true,
    },
  },
  {
    name: "diagnostics-stopped",
    title: "Diagnostics: daemon fermo",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: {
      page: "diagnostics",
      daemon: stopped,
      diagnostics: diagnosticsView(stoppedChecks, { daemonVersion: null }),
      log: logSix,
      unseen: true,
    },
  },

  /* --- Settings ----------------------------------------------------------- */
  {
    name: "settings",
    title: "Settings: aggiornamento pronto",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: {
      page: "settings",
      daemon: running(),
      agents: agentRows,
      permission: "authorized",
      update: ready(),
      unseen: true,
    },
  },
  {
    name: "settings-idle",
    title: "Settings: nessun aggiornamento",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: {
      page: "settings",
      daemon: running(),
      agents: agentRows,
      permission: "authorized",
      update: idle(NOW - 10 * 60_000),
      unseen: true,
    },
  },
  {
    name: "settings-available",
    title: "Settings: aggiornamento da scaricare",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { page: "settings", daemon: running(), agents: agentRows, update: available },
  },
  {
    name: "settings-downloading",
    title: "Settings: download in corso",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { page: "settings", daemon: running(), agents: agentRows, update: downloading },
  },
  {
    name: "settings-uninstall",
    title: "Settings: il foglio della disinstallazione",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { page: "settings", daemon: running(), agents: agentRows, permission: "authorized", update: ready() },
    after: async (t) => {
      await t.click("Uninstall…");
    },
  },
  {
    name: "settings-uninstall-done",
    title: "Settings: disinstallazione conclusa",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: {
      page: "settings",
      daemon: stopped,
      agents: agentRows,
      permission: "authorized",
      update: ready(),
      uninstallProgress: uninstallDone,
    },
    after: async (t) => {
      await t.click("Uninstall…");
      await t.click("Uninstall");
    },
  },
  {
    name: "settings-reset",
    title: "Settings: la conferma dell'azzeramento",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { page: "settings", daemon: running(), agents: agentRows, permission: "authorized", update: ready() },
    after: async (t) => {
      await t.click("Reset…");
    },
  },
  {
    name: "settings-channel",
    title: "Settings: la conferma sul canale",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "dark",
    data: { page: "settings", daemon: running(), agents: agentRows, permission: "authorized", update: ready() },
    after: async (t) => {
      await t.click("#channel-network");
    },
  },
  {
    name: "settings-light",
    title: "Settings: tema chiaro, notifiche negate, macOS in pacchetto",
    window: "connections",
    size: sizes.connections,
    lang: "en",
    theme: "light",
    data: {
      page: "settings",
      daemon: running(),
      agents: agentRows,
      permission: "denied",
      autostart: bundledMac,
      update: ready(),
    },
  },

  /* --- Pairing ------------------------------------------------------------ */
  {
    name: "pairing",
    title: "Pairing: il codice da scansionare",
    window: "pairing",
    size: sizes.pairing,
    lang: "en",
    theme: "dark",
    data: { daemon: running([adapters[0]!], emptySessions) },
  },
  {
    name: "pairing-confirm",
    title: "Pairing: la conferma locale",
    window: "pairing",
    size: sizes.pairing,
    lang: "en",
    theme: "dark",
    data: { daemon: running([adapters[0]!], emptySessions) },
    after: async (t) => {
      await t.emit("pairing-status", awaiting);
    },
  },
  {
    name: "pairing-connected",
    title: "Pairing: telefono collegato",
    window: "pairing",
    size: sizes.pairing,
    lang: "en",
    theme: "dark",
    data: { daemon: running([adapters[0]!], emptySessions) },
    after: async (t) => {
      await t.emit("pairing-status", { state: "confirmed", pairingId, name: "Pixel 8" } satisfies PairingView);
    },
  },
  {
    name: "pairing-expired",
    title: "Pairing: codice scaduto",
    window: "pairing",
    size: sizes.pairing,
    lang: "en",
    theme: "dark",
    data: { daemon: running([adapters[0]!], emptySessions) },
    after: async (t) => {
      await t.emit("pairing-status", {
        state: "ended",
        phase: "expired",
        reason: "expired",
        name: null,
      } satisfies PairingView);
    },
  },
  {
    name: "pairing-channel-off",
    title: "Pairing: canale spento, da accendere con un clic",
    window: "pairing",
    size: sizes.pairing,
    lang: "en",
    theme: "dark",
    data: { daemon: { ...running([adapters[0]!], emptySessions), channel: { state: "off" } } },
  },
  {
    name: "pairing-channel-error",
    title: "Pairing: il canale non si è acceso",
    window: "pairing",
    size: sizes.pairing,
    lang: "en",
    theme: "dark",
    data: {
      daemon: { ...running([adapters[0]!], emptySessions), channel: { state: "off" } },
      rejects: { set_channel: { kind: "stateLocked", message: "state.lock: AlreadyRunning" } },
    },
    after: async (t) => {
      await t.click("Turn on phone channel");
    },
  },
  {
    name: "pairing-daemon-off",
    title: "Pairing: daemon fermo",
    window: "pairing",
    size: sizes.pairing,
    lang: "en",
    theme: "dark",
    data: { daemon: stopped },
  },
  {
    name: "pairing-light",
    title: "Pairing: tema chiaro",
    window: "pairing",
    size: sizes.pairing,
    lang: "en",
    theme: "light",
    data: { daemon: running([adapters[0]!], emptySessions) },
  },

  /* --- Benvenuto ---------------------------------------------------------- */
  {
    name: "welcome",
    title: "Benvenuto: primo passo",
    window: "welcome",
    size: sizes.welcome,
    lang: "en",
    theme: "dark",
    data: { daemon: stopped },
  },
  {
    name: "welcome-setup",
    title: "Benvenuto: «Set up this computer»",
    window: "welcome",
    size: sizes.welcome,
    lang: "en",
    theme: "dark",
    data: { daemon: running([adapters[0]!], emptySessions), agents: setupAgents },
    after: async (t) => {
      await t.click("Get started");
    },
  },
  {
    name: "welcome-setup-allowed",
    title: "Benvenuto: secondo passo col permesso concesso",
    window: "welcome",
    size: sizes.welcome,
    lang: "en",
    theme: "dark",
    data: {
      daemon: running([adapters[0]!], emptySessions),
      agents: setupAgents,
      permission: "authorized",
      autostart: loginOn,
    },
    after: async (t) => {
      await t.click("Get started");
    },
  },
  {
    name: "welcome-missing",
    title: "Benvenuto: «Continue» spento finché mancano i passi obbligatori",
    window: "welcome",
    size: sizes.welcome,
    lang: "en",
    theme: "dark",
    // Il daemon non parte — l'avvio del passo è rifiutato — e le notifiche
    // non sono state chieste: manca tutto.
    data: {
      daemon: stopped,
      agents: setupAgents,
      autostart: loginOn,
      rejects: { daemon_start: { kind: "notReady", message: "pid 4321" } },
    },
    after: async (t) => {
      await t.click("Get started");
    },
  },
  {
    // Il permesso concesso e il daemon in esecuzione: «Continue» è acceso.
    name: "welcome-pairing",
    title: "Benvenuto: «Pair your phone»",
    window: "welcome",
    size: sizes.welcome,
    lang: "en",
    theme: "dark",
    data: {
      daemon: running([adapters[0]!], emptySessions),
      agents: setupAgents,
      permission: "authorized",
      autostart: loginOn,
    },
    after: async (t) => {
      await t.click("Get started");
      await t.click("Continue");
    },
  },
  {
    name: "welcome-channel-off",
    title: "Benvenuto: «Pair your phone» col canale spento",
    window: "welcome",
    size: sizes.welcome,
    lang: "en",
    theme: "dark",
    data: {
      daemon: { ...running([adapters[0]!], emptySessions), channel: { state: "off" } },
      agents: setupAgents,
      permission: "authorized",
      autostart: loginOn,
    },
    after: async (t) => {
      await t.click("Get started");
      await t.click("Continue");
    },
  },
  {
    name: "welcome-light",
    title: "Benvenuto: primo passo, tema chiaro",
    window: "welcome",
    size: sizes.welcome,
    lang: "en",
    theme: "light",
    data: { daemon: stopped },
  },
];

export const REAL_SIZES: Record<WindowName, { width: number; height: number }> = {
  popover: { width: 380, height: 616 },
  connections: { width: 1220, height: 840 },
  pairing: { width: 466, height: 598 },
  welcome: { width: 466, height: 558 },
};
