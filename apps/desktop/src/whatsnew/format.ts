// Letture della pagina «What's new», pure: dalla vista del processo al
// riassunto sotto il titolo, allo stato della scheda di un'integrazione e alle
// forme delle date. I testi vengono dai file di lingua nei componenti — qui
// soltanto attraverso `t` — e dalle note non entra mai un testo libero: la
// vista è tipizzata.

import type { TFunction } from "i18next";
import { agentState } from "../agents/format";
import type { AgentRow } from "../agents/types";
import type { DaemonView } from "../daemon/types";
import type { ReleaseItem, WhatsNewView } from "./types";

/** Lo stato della scheda di un'integrazione, secondo ciò che l'applicazione sa
 * dell'agente: trovato sul computer e non collegato, collegato, oppure
 * supportato ma non installato. */
export type IntegrationState = "found" | "connected" | "supported";

/** Lo stato della scheda di un'integrazione; `null` quando non c'è né pillola
 * né pulsante: una voce senza agente, oppure un agente che questa build non sa
 * collegare su questo sistema — o che non è ancora stato letto. */
export function integrationState(
  item: ReleaseItem,
  rows: AgentRow[] | null,
  view: DaemonView | null,
): IntegrationState | null {
  if (item.agent === null || rows === null) {
    return null;
  }
  const row = rows.find((candidate) => candidate.id === item.agent);
  if (row === undefined) {
    return null;
  }
  switch (agentState(row, view)) {
    case "installed":
      return "found";
    case "connected":
    case "starting":
    case "waiting":
      return "connected";
    case "notFound":
      return "supported";
    default:
      return null;
  }
}

/** Le schede di un genere: le integrazioni da una parte, le funzioni dall'altra. */
export function cardsOf(view: WhatsNewView, kind: "integration" | "feature"): ReleaseItem[] {
  return view.cards.filter((item) => item.kind === kind);
}

/** Il riassunto sotto il titolo: quante integrazioni, funzioni e correzioni
 * dall'ultimo aggiornamento, quando si conta da una versione precedente;
 * altrimenti il riassunto della versione installata, se c'è. */
export function subtitle(view: WhatsNewView, t: TFunction): string | null {
  if (view.previousVersion === null) {
    return view.summary;
  }
  const kinds: string[] = [];
  if (view.counts.integrations > 0) {
    kinds.push(t("whatsNewPage.since.integrations", { count: view.counts.integrations }));
  }
  if (view.counts.features > 0) {
    kinds.push(t("whatsNewPage.since.features", { count: view.counts.features }));
  }
  if (view.counts.fixes > 0) {
    kinds.push(t("whatsNewPage.since.fixes", { count: view.counts.fixes }));
  }
  const first = kinds[0] ?? "";
  const second = kinds[1] ?? "";
  const third = kinds[2] ?? "";
  if (kinds.length === 1) {
    return t("whatsNewPage.since.one", { kind: first });
  }
  if (kinds.length === 2) {
    return t("whatsNewPage.since.two", { first, second });
  }
  if (kinds.length === 3) {
    return t("whatsNewPage.since.many", { first, second, third });
  }
  return null;
}

const DAY: Intl.DateTimeFormatOptions = { month: "short", day: "numeric", year: "numeric" };

/** Il giorno di un rilascio, `YYYY-MM-DD` nelle note, come data locale nella
 * lingua dell'interfaccia; una data che non è in quella forma resta com'è. */
export function releaseDate(date: string, locale: string): string {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date);
  if (match === null) {
    return date;
  }
  // Mezzogiorno UTC, formato in UTC: il giorno non cambia col fuso.
  const day = new Date(Date.UTC(Number(match[1] ?? 0), Number(match[2] ?? 1) - 1, Number(match[3] ?? 1), 12));
  return new Intl.DateTimeFormat(locale, { ...DAY, timeZone: "UTC" }).format(day);
}

/** La riga «installed» della versione installata: «installed today» se la
 * prima esecuzione di questa versione è stata oggi, altrimenti la data locale.
 * Senza data — il processo non la ricordava —, `null`. */
export function installedText(
  milliseconds: number | null,
  t: TFunction,
  locale: string,
  now: number = Date.now(),
): string | null {
  if (milliseconds === null) {
    return null;
  }
  const date = new Date(milliseconds);
  const today = new Date(now);
  const sameDay =
    date.getFullYear() === today.getFullYear() &&
    date.getMonth() === today.getMonth() &&
    date.getDate() === today.getDate();
  if (sameDay) {
    return t("whatsNewPage.installedToday");
  }
  return t("whatsNewPage.installed", { date: new Intl.DateTimeFormat(locale, DAY).format(date) });
}
