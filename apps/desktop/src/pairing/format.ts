// Letture della finestra di pairing, pure: dai tipi del processo Rust alle
// forme che l'interfaccia mostra. Nessun testo qui: i testi vengono dai file di
// lingua nei componenti.

import type { PairingConflict, PairingView } from "./types";

/** `482913` diventa `482 913`: il codice breve si legge a gruppi di tre. */
export function groupShortCode(code: string): string {
  return code.replace(/(.{3})(?=.)/g, "$1 ");
}

/** Quanto resta alla scadenza, mai negativo. */
export function remainingMs(expiresAtMs: number, now: number): number {
  return Math.max(0, expiresAtMs - now);
}

/** `87` secondi diventano `1:27`. */
export function clock(seconds: number): string {
  const whole = Math.max(0, Math.floor(seconds));
  const minutes = Math.floor(whole / 60);
  const rest = whole % 60;
  return `${minutes}:${String(rest).padStart(2, "0")}`;
}

/** Il conto alla rovescia di una finestra. */
export function countdown(expiresAtMs: number, now: number): string {
  return clock(remainingMs(expiresAtMs, now) / 1000);
}

/** Quanto della finestra resta aperta, da 1 (appena aperta) a 0 (scaduta).
 * L'anello non conosce la durata della finestra: gli si dice com'era all'apertura. */
export function fraction(leftMs: number, totalMs: number): number {
  if (totalMs <= 0) {
    return 0;
  }
  return Math.min(1, Math.max(0, leftMs / totalMs));
}

/** Il disegno del QR come sorgente di un'immagine: un SVG non può eseguire
 * nulla in un `img`, e il processo Rust lo genera senza elementi attivi. */
export function qrSource(svg: string): string {
  return `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
}

/** La finestra non cambia più: l'associazione è scritta oppure non ci sarà. */
export function isTerminal(view: PairingView): boolean {
  return view.state === "confirmed" || view.state === "ended";
}

/** Come si legge la conclusione di una finestra: quale testo mostrare. */
export type OutcomeKey =
  | "connected"
  | "expired"
  | "declined"
  | "cancelled"
  | "cancelledHere"
  | "attempts"
  | "linkLost"
  | "alreadyPaired"
  | "failed"
  | "interrupted";

export type Outcome = {
  key: OutcomeKey;
  name: string | null;
  /** La voce attiva con la stessa chiave del telefono (AD-070), soltanto con
   * `alreadyPaired`: è quella che «Revoke and pair again» revoca. */
  conflict?: PairingConflict | null;
};

/** Il testo dell'esito da una finestra conclusa. Un motivo che non si
 * riconosce non si inventa: vale il guasto generico. */
export function outcomeOf(view: Extract<PairingView, { state: "confirmed" | "ended" }>): Outcome {
  if (view.state === "confirmed") {
    return { key: "connected", name: view.name };
  }
  const name = view.name;
  switch (view.phase) {
    case "expired":
      return { key: "expired", name };
    case "interrupted":
      return { key: "interrupted", name };
    case "cancelled":
      if (view.reason === "localConfirmation") {
        return { key: "declined", name };
      }
      if (view.reason === "controller") {
        return { key: "cancelled", name };
      }
      // Annullata da questo computer (`cancelPairing`, AD-070).
      if (view.reason === "cancelled") {
        return { key: "cancelledHere", name };
      }
      if (view.reason === "attempts") {
        return { key: "attempts", name };
      }
      if (view.reason === "linkLost") {
        return { key: "linkLost", name };
      }
      return { key: "failed", name };
    case "failed":
      // Il telefono porta la chiave di una voce già attiva (AD-070): la
      // finestra nomina quella voce.
      if (view.reason === "alreadyPaired" && view.conflict != null) {
        return { key: "alreadyPaired", name, conflict: view.conflict };
      }
      return { key: "failed", name };
    default:
      return { key: "failed", name };
  }
}
