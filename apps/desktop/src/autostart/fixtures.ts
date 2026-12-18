// Fixture dell'avvio al login per le prove: gli stessi documenti che il
// processo Rust invia alla webview, con dati inventati di prova.

import type { AutostartView } from "./types";

/** Spento: nessuna delle due registrazioni c'è. */
export const off: AutostartView = {
  enabled: false,
  partial: false,
  daemon: { state: "absent" },
  app: { state: "absent" },
};

/** Accesso: daemon e applicazione sono registrati. */
export const on: AutostartView = {
  enabled: true,
  partial: false,
  daemon: { state: "registered" },
  app: { state: "registered" },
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
};

/** La lettura della registrazione del daemon non è riuscita. */
export const failed: AutostartView = {
  ...on,
  daemon: { state: "failed", kind: "platform", message: "protezione non verificabile: xattr" },
};
