// Fixture dell'avvio al login per le prove: gli stessi documenti che il
// processo Rust invia alla webview, con dati inventati di prova.

import type { AutostartView } from "./types";

/** Spento: nessuna delle due registrazioni c'è. */
export const off: AutostartView = {
  enabled: false,
  partial: false,
  daemon: { state: "absent" },
  app: { state: "absent" },
  stopsDaemon: false,
};

/** Accesso: daemon e applicazione sono registrati. */
export const on: AutostartView = {
  enabled: true,
  partial: false,
  daemon: { state: "registered" },
  app: { state: "registered" },
  stopsDaemon: false,
};

/** Parziale: manca il daemon. */
export const partial: AutostartView = { ...on, partial: true, daemon: { state: "absent" } };

/** In sviluppo: il daemon è registrato, l'applicazione non sta in un pacchetto. */
export const development: AutostartView = {
  ...on,
  app: { state: "unavailable", reason: "notInBundle" },
};

/** Su macOS l'utente ha spento Totum fra gli elementi di accesso. */
export const requiresApproval: AutostartView = { ...on, app: { state: "requiresApproval" } };

/** Su macOS in pacchetto (DA7e): l'agente del daemon è registrato, e
 * spegnere l'interruttore ferma il daemon. */
export const bundled: AutostartView = { ...on, stopsDaemon: true };

/** Su macOS in pacchetto (DA7e) c'è ancora il Launch Agent di `totum autostart`:
 * funziona, ma va sostituito. */
export const legacy: AutostartView = {
  ...on,
  partial: true,
  daemon: { state: "legacy", detail: "/Users/a/Library/LaunchAgents/app.homun.totum.daemon.plist" },
  stopsDaemon: true,
};

/** Un file con il nome di Totum scritto da un altro. */
export const foreign: AutostartView = {
  enabled: true,
  partial: true,
  daemon: { state: "registered" },
  app: {
    state: "incompatible",
    detail:
      "/home/a/.config/autostart/totum.desktop: non è stato scritto da Totum: manca la riga X-Totum-Owned=true",
  },
  stopsDaemon: false,
};

/** La lettura della registrazione del daemon non è riuscita. */
export const failed: AutostartView = {
  ...on,
  daemon: { state: "failed", kind: "platform", message: "protezione non verificabile: xattr" },
};

/** Su macOS in pacchetto il plist dell'agente non c'è: si installa Totum di
 * nuovo. */
export const agentMissing: AutostartView = {
  ...bundled,
  daemon: {
    state: "failed",
    kind: "agentMissing",
    message: "SMAppService.agent: il plist com.homun.totum.daemon.plist non è nel pacchetto",
  },
};
