// Fixture degli aggiornamenti per le prove: gli stessi documenti che il
// processo Rust invia alla webview, con dati inventati di prova.

import type {
  Channel,
  Next,
  Release,
  UnavailableReason,
  UpdateErrorKind,
  UpdateView,
} from "./types";

export const MINUTE = 60_000;
/** L'istante della prova, letto dall'orologio: chi renderizza senza passare
 * `now` — la pagina delle impostazioni — legge lo stesso. */
export const NOW = Date.now();
export const CURRENT = "0.1.0";
export const CHECKED = NOW - 10 * MINUTE;

const release: Release = { version: "1.2.0", date: "2026-12-19T10:00:00Z" };

/** Ciò che ogni vista che controlla porta. */
const base = { currentVersion: CURRENT, channel: "stable" as const, checkedAtMs: CHECKED };

/** Non controlla, per il motivo dato. */
export function unavailable(reason: UnavailableReason): UpdateView {
  return { state: "unavailable", reason, currentVersion: CURRENT };
}

/** Quieta: l'ultimo controllo è riuscito allora, o mai. */
export function idle(checkedAtMs: number | null = CHECKED): UpdateView {
  return { state: "idle", currentVersion: CURRENT, channel: "stable", checkedAtMs };
}

export const checking: UpdateView = {
  state: "checking",
  currentVersion: CURRENT,
  channel: "stable",
  checkedAtMs: CHECKED,
};

/** C'è un aggiornamento e non si scarica da solo. */
export const available: UpdateView = { state: "available", ...base, update: release };

/** A metà di un download con la dimensione dichiarata. */
export const downloading: UpdateView = {
  state: "downloading",
  ...base,
  update: release,
  receivedBytes: 13_631_488,
  totalBytes: 32_454_784,
};

/** Senza la dimensione dichiarata. */
export const downloadingUnknown: UpdateView = { ...downloading, totalBytes: null };

/** Scaricato e verificato. */
export function ready(channel: Channel = "stable"): UpdateView {
  return { state: "ready", ...base, channel, update: release };
}

export const installing: UpdateView = { state: "installing", ...base, update: release };

/** Un fallimento, con o senza qualcosa da rifare. */
export function failed(kind: UpdateErrorKind, next: Next | null = null): UpdateView {
  return {
    state: "error",
    currentVersion: CURRENT,
    channel: "stable",
    checkedAtMs: CHECKED,
    kind,
    message: "dettaglio tecnico",
    next,
  };
}

/** «Download» di nuovo, dopo un download fallito. */
export const downloadAgain: Next = { action: "download", update: release };

/** «Restart to update» di nuovo, dopo un'installazione fallita. */
export const installAgain: Next = { action: "install", update: release };
