// Come si mostra lo stato del daemon: il colore del punto e il testo della
// riga di stato, gli stessi nel popover e nella finestra Connections.

import type { TFunction } from "i18next";
import type { DaemonView } from "../daemon/types";

export type Tone = "running" | "stopped" | "pending" | "error" | "off";

export function toneOf(view: DaemonView | null): Tone {
  switch (view?.state) {
    case "running":
      return "running";
    case "stopped":
      return "stopped";
    case "starting":
    case "stopping":
      return "pending";
    case "error":
      return "error";
    default:
      return "off";
  }
}

/** Lo stato senza il canale: per la scheda «Daemon» e per il piè della barra. */
export function stateLabel(view: DaemonView | null, t: TFunction): string {
  switch (view?.state) {
    case "running":
      return t("daemon.status.running");
    case "starting":
      return t("daemon.status.starting");
    case "stopping":
      return t("daemon.status.stopping");
    case "stopped":
      return t("daemon.status.stopped");
    case "error":
      return t(`errors.${view.kind}`);
    default:
      return "";
  }
}

/** La riga di stato del popover: con la porta quando il canale è in ascolto,
 * e da fermo con ciò che ne segue per i telefoni. */
export function statusLabel(view: DaemonView | null, t: TFunction): string {
  if (view?.state === "running" && view.channel?.state === "listening") {
    return t("daemon.status.runningWithChannel", { port: view.channel.port });
  }
  if (view?.state === "stopped") {
    return t("daemon.status.stoppedWithPhones");
  }
  return stateLabel(view, t);
}

/** Il daemon risulta fermo: l'avvio è l'azione sensata. Vale anche per la
 * radice di stato assente, che è un account su cui il daemon non ha mai
 * girato. */
export function canStart(view: DaemonView | null): boolean {
  return view?.state === "stopped" || (view?.state === "error" && view.kind === "stateAbsent");
}
