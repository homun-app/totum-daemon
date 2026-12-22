// Fixture della finestra di pairing per le prove: gli stessi documenti che il
// processo Rust invia alla webview, con dati inventati di prova.

import type { PairingConflict, PairingOpenedView, PairingReason, PairingView } from "./types";

/** Il 18 dicembre 2026, alle 10:00 UTC: l'istante dell'apertura. */
export const openedAt = Date.UTC(2026, 11, 18, 10);

export const pairingId = "5b4c3d2e1f00a9b8c7d6e5f4a3b2c1d0";

/** Un disegno com'è quello del processo Rust, in piccolo. */
export const qrSvg =
  '<svg xmlns="http://www.w3.org/2000/svg" width="29" height="29" viewBox="0 0 29 29" shape-rendering="crispEdges"><rect width="29" height="29" fill="#fff"/><path d="M4 4h7v1h-7zM5 5h1v1h-1zM10 5h1v1h-1zM4 6h7v1h-7z" fill="#111"/></svg>';

/** La finestra si chiude dopo 87 secondi: «1:27». */
export const expiresAtMs = openedAt + 87_000;

export function opened(overrides: Partial<PairingOpenedView> = {}): PairingOpenedView {
  return {
    pairingId,
    qrSvg,
    shortCode: "482913",
    expiresAtMs,
    channelPort: 7777,
    ...overrides,
  };
}

export const listening: PairingView = { state: "listening", pairingId, expiresAtMs };

export const pending = {
  name: "Pixel 8",
  fingerprint: "0123456789abcdef",
  code: "48120937",
  controllerId: "1f2e3d4c5b6a79881f2e3d4c5b6a7988",
};

export const awaiting: PairingView = {
  state: "awaitingConfirmation",
  pairingId,
  expiresAtMs: openedAt + 58_000,
  pending,
};

export const committing: PairingView = { state: "committing", pairingId, name: "Pixel 8" };

export const confirmed: PairingView = { state: "confirmed", pairingId, name: "Pixel 8" };

export function ended(
  phase: "expired" | "cancelled" | "failed" | "interrupted",
  reason: PairingReason | null = null,
  name: string | null = null,
  conflict: PairingConflict | null = null,
): PairingView {
  return { state: "ended", phase, reason, name, conflict };
}

/** Il telefono già attivo con la stessa chiave (AD-070). */
export const conflict = { controllerId: "1f2e3d4c5b6a79881f2e3d4c5b6a7988", name: "Fabio's iPhone" };
