// Letture degli aggiornamenti, pure: quanto tempo è passato dall'ultimo
// controllo, l'avanzamento di un download, chi sta su una Beta e quando il
// daemon non è della versione dell'applicazione. Nessun testo qui: i testi
// vengono dai file di lingua nei componenti.

import type { TFunction } from "i18next";
import type { DaemonView } from "../daemon/types";
import type { UpdateView } from "./types";

const SECOND = 1_000;
const MINUTE = 60 * SECOND;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/** La riga dell'ultimo controllo: mai, adesso, poi minuti, ore e giorni. Un
 * istante nel futuro — l'orologio riportato indietro — vale come adesso. */
export function checkedAgo(checkedAtMs: number | null, nowMs: number, t: TFunction): string {
  if (checkedAtMs === null) {
    return t("updates.checkedNever");
  }
  const passed = Math.max(0, nowMs - checkedAtMs);
  if (passed < MINUTE) {
    return t("updates.checkedNow");
  }
  if (passed < HOUR) {
    return t("updates.checked.minutes", { count: Math.floor(passed / MINUTE) });
  }
  if (passed < DAY) {
    return t("updates.checked.hours", { count: Math.floor(passed / HOUR) });
  }
  return t("updates.checked.days", { count: Math.floor(passed / DAY) });
}

/** La percentuale di avanzamento, quando la dimensione è dichiarata. */
export function percent(received: number, total: number | null): number | null {
  if (total === null || total <= 0) {
    return null;
  }
  return Math.min(100, Math.floor((received * 100) / total));
}

/** I byte ricevuti in megabyte, con una decina: `12.3 MB`. */
export function megabytes(bytes: number): string {
  const size = bytes / 1_048_576;
  return `${size.toFixed(size >= 100 ? 0 : 1)} MB`;
}

/** La versione porta un pre-rilascio: chi la esegue sta su una Beta. */
export function isPreRelease(version: string): boolean {
  return /^\d+\.\d+\.\d+-/.test(version);
}

/** Il daemon in esecuzione è di un'altra versione dell'applicazione: la sua
 * versione, che si aggiorna soltanto riavviando Totum. */
export function daemonMismatch(view: DaemonView | null, currentVersion: string): string | null {
  if (view === null || view.state !== "running" || view.hubVersion === currentVersion) {
    return null;
  }
  return view.hubVersion;
}

/** Una fase transitiva: nient'altro si avvia finché dura. */
export function working(view: UpdateView | null): boolean {
  return (
    view?.state === "checking" || view?.state === "downloading" || view?.state === "installing"
  );
}
