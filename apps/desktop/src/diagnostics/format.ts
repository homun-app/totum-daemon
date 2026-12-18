// Letture della diagnostica, pure: dai dati tipizzati del processo ai testi
// della pagina, al riassunto copiato e alle forme del tempo. I testi vengono
// dai file di lingua nei componenti — qui soltanto attraverso `t` — e dai
// dati del daemon non entra mai un testo libero: la vista è tipizzata, e ciò
// che in lei potrebbe essere libero (una versione, il nome di un adapter) è
// un gettone o non esce.

import type { TFunction } from "i18next";
import type { ErrorKind } from "../daemon/types";
import type {
  AdapterSummary,
  AdminChannelDetail,
  AgentsDetail,
  Checks,
  DaemonDetail,
  DiagnosticsView,
  Headline,
  LogRecordView,
  LoginDetail,
  PhoneChannelDetail,
  StateFolderDetail,
  UnexpectedStop,
} from "./types";

/** I controlli, nell'ordine in cui la pagina li elenca. */
export const CHECKS = [
  "daemon",
  "adminChannel",
  "stateFolder",
  "phoneChannel",
  "agents",
  "login",
] as const;

export type CheckName = (typeof CHECKS)[number];

/** I filtri della tabella, nell'ordine della bozza. */
export const LOG_FILTERS = ["all", "warnings", "errors"] as const;

/** Una versione che può uscire dall'applicazione: comincia con una cifra e
 * continua con lettere, cifre, `.`, `-`, `_` e `+`, com'è una versione
 * semantica. Altro — un percorso, un nome, un'impronta — non è una versione,
 * e non si copia. Il processo la controlla già: qui è la seconda barriera. */
export function token(value: string, max: number): string | null {
  return value.length <= max && /^[0-9][A-Za-z0-9._+-]*$/.test(value) ? value : null;
}

/** Un nome di adapter: minuscole, cifre, `.`, `-` e `_`, com'è nel log. */
export function adapterName(value: string): string {
  return value.length <= 64 && /^[a-z][a-z0-9._-]*$/.test(value) ? value : "unknown";
}

function reason(kind: ErrorKind, t: TFunction): string {
  return t(`errors.${kind}`);
}

export function daemonText(detail: DaemonDetail, t: TFunction): string {
  switch (detail.state) {
    case "running":
      return t("diagnosticsPage.checks.running");
    case "starting":
      return t("diagnosticsPage.checks.starting");
    case "stopping":
      return t("diagnosticsPage.checks.stopping");
    case "stopped":
      return t("diagnosticsPage.checks.stopped");
    case "notSetUp":
      return t("diagnosticsPage.checks.notSetUp");
    case "wontStart":
      return t("diagnosticsPage.checks.wontStart", { reason: reason(detail.kind, t) });
    case "error":
      return t("diagnosticsPage.checks.unreadable", { reason: reason(detail.kind, t) });
  }
}

export function adminChannelText(detail: AdminChannelDetail, t: TFunction): string {
  switch (detail.state) {
    case "reachable":
      return t("diagnosticsPage.checks.reachable");
    case "daemonStopped":
      return t("diagnosticsPage.checks.notChecked");
    case "notSetUp":
      return t("diagnosticsPage.checks.notSetUp");
    case "foreignAccount":
      return t("diagnosticsPage.checks.foreignAccount");
    case "unreachable":
      return t("diagnosticsPage.checks.unreadable", { reason: reason(detail.kind, t) });
    case "unsupported":
      return t("diagnosticsPage.checks.unsupported");
  }
}

export function stateFolderText(detail: StateFolderDetail, t: TFunction): string {
  switch (detail.state) {
    case "ownerOnly":
      return t("diagnosticsPage.checks.ownerOnly");
    case "notSetUp":
      return t("diagnosticsPage.checks.notSetUp");
    case "wrongProtections":
      return t("diagnosticsPage.checks.wrongProtections");
    case "unreadable":
      return t("diagnosticsPage.checks.unreadable", { reason: reason(detail.kind, t) });
  }
}

export function phoneChannelText(detail: PhoneChannelDetail, t: TFunction): string {
  switch (detail.state) {
    case "listening":
      return t("diagnosticsPage.checks.listening", { port: detail.port });
    case "off":
      return t("diagnosticsPage.checks.off");
    case "configured":
      return t("diagnosticsPage.checks.configured", { port: detail.port });
    case "notReported":
      return t("diagnosticsPage.checks.notReported");
    case "unreadable":
      return t("diagnosticsPage.checks.unreadable", { reason: reason(detail.kind, t) });
  }
}

export function agentsText(detail: AgentsDetail, t: TFunction): string {
  if (detail.state === "none") {
    return t("diagnosticsPage.checks.noAgents");
  }
  if (detail.state === "notRunning") {
    return t("diagnosticsPage.checks.notChecked");
  }
  const ready = t("diagnosticsPage.checks.ready", { ready: detail.ready, total: detail.total });
  return detail.retrying > 0
    ? `${ready} ${t("diagnosticsPage.checks.waiting", { count: detail.retrying })}`
    : ready;
}

export function loginText(detail: LoginDetail, t: TFunction): string {
  switch (detail.state) {
    case "on":
      return t("diagnosticsPage.checks.on");
    case "partial":
      return t("diagnosticsPage.checks.partial");
    case "requiresApproval":
      return t("diagnosticsPage.checks.requiresApproval");
    case "off":
      return t("diagnosticsPage.checks.off");
    case "unavailable":
      return t("diagnosticsPage.checks.notAvailable");
    case "unreadable":
      return t("diagnosticsPage.checks.unreadable", { reason: reason(detail.kind, t) });
  }
}

/** Il nome di un controllo. */
export function checkName(name: CheckName, t: TFunction): string {
  return t(`diagnosticsPage.checks.${name}`);
}

/** Ciò che ogni controllo dice, per nome. */
export function checkTexts(checks: Checks, t: TFunction): Record<CheckName, string> {
  return {
    daemon: daemonText(checks.daemon.detail, t),
    adminChannel: adminChannelText(checks.adminChannel.detail, t),
    stateFolder: stateFolderText(checks.stateFolder.detail, t),
    phoneChannel: phoneChannelText(checks.phoneChannel.detail, t),
    agents: agentsText(checks.agents.detail, t),
    login: loginText(checks.login.detail, t),
  };
}

/** Le azioni che il problema in evidenza offre: avviare il daemon («Start
 * daemon», o «Try again» dopo un avvio fallito) e aprire Agents. Le altre
 * spiegazioni non hanno azioni: la correzione è dell'utente. */
export function headlineActions(headline: Headline): readonly ("start" | "agents")[] {
  switch (headline.problem) {
    case "daemonStopped":
    case "daemonWontStart":
      return ["start"];
    case "agentBackoff":
      return ["agents"];
    case "daemonError":
    case "stateProtections":
    case "none":
      return [];
  }
}

/** Il problema in evidenza offre anche «Export report…»: quando il daemon è
 * il guasto, il report serve a capire perché. */
export function headlineOffersExport(headline: Headline): boolean {
  return headline.problem === "daemonWontStart" || headline.problem === "daemonError";
}

/** Il colore del riquadro: rosso per un guasto, ambra per ciò che aspetta
 * l'utente; `null` quando non c'è un problema da mostrare. */
export function headlineTone(headline: Headline): "error" | "warning" | null {
  switch (headline.problem) {
    case "daemonWontStart":
    case "daemonError":
    case "stateProtections":
      return "error";
    case "daemonStopped":
    case "agentBackoff":
      return "warning";
    case "none":
      return null;
  }
}

export function headlineText(
  headline: Headline,
  t: TFunction,
): { title: string; body: string } | null {
  switch (headline.problem) {
    case "daemonStopped":
      return {
        title: t("diagnosticsPage.headline.daemonStopped.title"),
        body: t("diagnosticsPage.headline.daemonStopped.body"),
      };
    case "daemonWontStart":
      return {
        title: t("diagnosticsPage.headline.daemonWontStart.title"),
        body: t("diagnosticsPage.headline.daemonWontStart.body", {
          reason: reason(headline.kind, t),
        }),
      };
    case "daemonError":
      return {
        title: t("diagnosticsPage.headline.daemonError.title"),
        body: t("diagnosticsPage.headline.daemonError.body", { reason: reason(headline.kind, t) }),
      };
    case "agentBackoff":
      return {
        title: t("diagnosticsPage.headline.agentBackoff.title"),
        body: t("diagnosticsPage.headline.agentBackoff.body", { count: headline.retrying }),
      };
    case "stateProtections":
      return {
        title: t("diagnosticsPage.headline.stateProtections.title"),
        body: t("diagnosticsPage.headline.stateProtections.body"),
      };
    case "none":
      return null;
  }
}

/** La chiave della frase sull'arresto inatteso: senza motivo è `unknown`. */
export function causeKey(cause: UnexpectedStop["cause"]): "fatal" | "journal" | "channelBind" | "unknown" {
  return cause ?? "unknown";
}

/** `HH:MM:SS` dell'ora locale. */
export function formatTime(milliseconds: number, locale: string): string {
  return new Intl.DateTimeFormat(locale, {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
    hourCycle: "h23",
  }).format(new Date(milliseconds));
}

/** `HH:MM` dell'ora locale, per «Checked HH:MM». */
export function formatClock(milliseconds: number, locale: string): string {
  return new Intl.DateTimeFormat(locale, {
    hour: "2-digit",
    minute: "2-digit",
    hourCycle: "h23",
  }).format(new Date(milliseconds));
}

/** La data di un arresto inatteso: giorno, mese e ora; l'anno soltanto quando
 * non è quello corrente. */
export function formatStopDate(
  milliseconds: number,
  locale: string,
  now: number = Date.now(),
): string {
  const date = new Date(milliseconds);
  const sameYear = date.getFullYear() === new Date(now).getFullYear();
  const options: Intl.DateTimeFormatOptions = sameYear
    ? { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23" }
    : {
        month: "short",
        day: "numeric",
        year: "numeric",
        hour: "2-digit",
        minute: "2-digit",
        hourCycle: "h23",
      };
  return new Intl.DateTimeFormat(locale, options).format(new Date(milliseconds));
}

/** Quando si fermò il daemon e perché, in una riga; senza arresti, lo dice. */
export function stopText(
  stop: UnexpectedStop | null,
  t: TFunction,
  locale: string,
  now: number = Date.now(),
): string {
  if (stop === null) {
    return t("diagnosticsPage.report.noStop");
  }
  const when = formatStopDate(stop.atMs, locale, now);
  return t("diagnosticsPage.summary.lastStop", {
    when,
    cause: t(`diagnosticsPage.report.cause.${causeKey(stop.cause)}`),
  });
}

/** Un identificativo lungo, alle prime e alle ultime quattro cifre; uno
 * corto, com'è. */
export function shortId(value: string): string {
  return value.length > 12 ? `${value.slice(0, 4)}…${value.slice(-4)}` : value;
}

const IDENTIFIERS = ["adapter", "controller", "session", "request", "project"] as const;

/** Gli identificativi di un record, `nome=valore`: sono tutto il suo dettaglio. */
export function logDetail(record: LogRecordView): string {
  return IDENTIFIERS.flatMap((name) => {
    const value = record[name];
    return value === undefined ? [] : [`${name}=${shortId(value)}`];
  }).join(" · ");
}

/** Il colore del livello, com'è nel record. */
export function logTone(level: string): "error" | "warn" | "info" {
  return level === "error" ? "error" : level === "warn" ? "warn" : "info";
}

/** La riga dell'arresto inatteso nel riassunto: senza arresti lo dice per
 * esteso, perché lì non c'è la didascalia del riquadro. */
export function summaryStopText(
  stop: UnexpectedStop | null,
  t: TFunction,
  locale: string,
  now: number = Date.now(),
): string {
  return stop === null ? t("diagnosticsPage.summary.noStop") : stopText(stop, t, locale, now);
}

/** `totum-report-<data>.json`, con la data locale di oggi. */
export function reportFileName(date: Date = new Date()): string {
  const pad = (value: number) => String(value).padStart(2, "0");
  const day = `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
  return `totum-report-${day}.json`;
}

function adapterText(adapter: AdapterSummary, t: TFunction): string {
  const state = t(`agents.state.${adapter.state}`);
  const detail =
    adapter.consecutiveFailures > 0
      ? t("diagnosticsPage.summary.failures", {
          state,
          count: adapter.consecutiveFailures,
        })
      : state;
  return `${adapterName(adapter.name)} ${detail}`;
}

/** Il riassunto in testo semplice che «Copy summary» porta negli appunti:
 * versioni, sistema, l'esito di ogni controllo e lo stato di ogni agente. */
export function summaryText(view: DiagnosticsView, t: TFunction, locale: string): string {
  // Una versione che il daemon dà ma non è una versione — un nome, un
  // percorso — non esce: si dice «unknown», come un adapter senza nome.
  const daemon =
    view.daemonVersion === null
      ? t("diagnosticsPage.summary.notRunning")
      : (token(view.daemonVersion, 32) ?? "unknown");
  const texts = checkTexts(view.checks, t);
  const adapters = view.adapters.map((adapter) => adapterText(adapter, t)).join(", ");
  return [
    t("diagnosticsPage.summary.title"),
    t("diagnosticsPage.summary.versions", {
      app: token(view.appVersion, 32) ?? "unknown",
      daemon,
      os: view.system.os,
      arch: view.system.arch,
    }),
    ...CHECKS.map((name) => `${checkName(name, t)}: ${texts[name]}`),
    view.adapters.length === 0
      ? t("diagnosticsPage.summary.noAdapters")
      : t("diagnosticsPage.summary.adapters", { list: adapters }),
    summaryStopText(view.unexpectedStop, t, locale),
  ].join("\n");
}
