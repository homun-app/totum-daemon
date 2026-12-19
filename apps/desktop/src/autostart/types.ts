// Specchio dei tipi serializzabili del processo Rust (`src-tauri/src/autostart`):
// la stessa forma in camelCase, tenuta a mano allineata.

import type { ErrorKind } from "../daemon/types";

/** Perché una registrazione qui non si può avere. */
export type UnavailableReason =
  /** L'eseguibile non sta in un pacchetto `.app`: in sviluppo non si tenta. */
  | "notInBundle"
  /** Il sistema non ha il meccanismo. */
  | "unsupportedSystem";

/** Come sta una delle due registrazioni dell'avvio al login — il daemon e
 * l'applicazione — letta dal sistema. */
export type PartView =
  | { state: "registered" }
  | { state: "absent" }
  /** Al posto della registrazione c'è un oggetto che non si riconosce. */
  | { state: "incompatible"; detail: string }
  | { state: "unavailable"; reason: UnavailableReason }
  /** C'è, ma l'utente l'ha spenta nelle impostazioni di sistema. */
  | { state: "requiresApproval" }
  /** DA7e, su macOS in pacchetto: c'è ancora l'elemento di avvio di una
   * versione precedente — il Launch Agent fatto da `totum autostart` o
   * dall'applicazione prima dell'agente — accanto all'agente. Funziona, ma va
   * sostituito: l'interruttore è acceso e da riparare. */
  | { state: "legacy"; detail: string }
  /** Leggerla non è riuscito: la categoria dice che cosa mostrare. */
  | { state: "failed"; kind: ErrorKind; message: string };

export type AutostartView = {
  /** L'interruttore è acceso: almeno una registrazione c'è. */
  enabled: boolean;
  /** Ne manca una: «Only partly set up», con «Repair». */
  partial: boolean;
  daemon: PartView;
  app: PartView;
  /** DA7e, su macOS in pacchetto: registrare l'elemento del daemon lo avvia
   * e toglierlo lo ferma, così spegnere l'interruttore ferma il daemon. La
   * didascalia sotto l'interruttore lo dice; altrove non lo tocca. */
  stopsDaemon: boolean;
};
