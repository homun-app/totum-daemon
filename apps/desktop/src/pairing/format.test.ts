import { describe, expect, it } from "vitest";
import { qrSvg } from "./fixtures";
import { clock, countdown, fraction, groupShortCode, isTerminal, outcomeOf, qrSource } from "./format";
import type { PairingView } from "./types";

const now = Date.UTC(2026, 11, 18, 10);
const expiresAtMs = now + 87_000;

describe("letture della finestra di pairing", () => {
  it("raggruppano il codice breve a tre cifre", () => {
    expect(groupShortCode("482913")).toBe("482 913");
    expect(groupShortCode("000000")).toBe("000 000");
  });

  it("scrivono il conto alla rovescia come minuti e secondi, mai negativo", () => {
    expect(countdown(expiresAtMs, now)).toBe("1:27");
    expect(countdown(expiresAtMs, now + 87_000)).toBe("0:00");
    expect(countdown(expiresAtMs, now + 120_000)).toBe("0:00");
    expect(clock(125)).toBe("2:05");
    expect(clock(60)).toBe("1:00");
    expect(clock(59.9)).toBe("0:59");
  });

  it("dicono quanta finestra resta all'anello, fra zero e uno", () => {
    expect(fraction(87_000, 120_000)).toBeCloseTo(0.725, 5);
    expect(fraction(150_000, 120_000)).toBe(1);
    expect(fraction(-5, 120_000)).toBe(0);
    expect(fraction(10, 0)).toBe(0);
  });

  it("mostrano il QR come immagine di un SVG, che in un `img` non esegue nulla", () => {
    const source = qrSource(qrSvg);
    expect(source.startsWith("data:image/svg+xml;utf8,")).toBe(true);
    expect(source).not.toContain("<");
    expect(decodeURIComponent(source.slice("data:image/svg+xml;utf8,".length))).toBe(qrSvg);
  });

  it("sanno quando la finestra non cambia più", () => {
    expect(isTerminal({ state: "listening", pairingId: "x", expiresAtMs: 0 })).toBe(false);
    expect(isTerminal({ state: "awaitingConfirmation", pairingId: "x", expiresAtMs: 0, pending: { name: "n", fingerprint: "f", code: "c", controllerId: "i" } })).toBe(false);
    expect(isTerminal({ state: "committing", pairingId: "x", name: null })).toBe(false);
    expect(isTerminal({ state: "confirmed", pairingId: "x", name: null })).toBe(true);
    expect(isTerminal({ state: "ended", phase: "expired", reason: null, name: null })).toBe(true);
  });

  it("leggono l'esito di una finestra conclusa dal suo motivo", () => {
    expect(outcomeOf({ state: "confirmed", pairingId: "x", name: "Pixel 8" })).toEqual({ key: "connected", name: "Pixel 8" });
    expect(outcomeOf({ state: "confirmed", pairingId: "x", name: null })).toEqual({ key: "connected", name: null });
    const cases: [PairingView, string][] = [
      [{ state: "ended", phase: "expired", reason: "expired", name: null }, "expired"],
      [{ state: "ended", phase: "interrupted", reason: null, name: null }, "interrupted"],
      [{ state: "ended", phase: "cancelled", reason: "localConfirmation", name: "Pixel 8" }, "declined"],
      [{ state: "ended", phase: "cancelled", reason: "controller", name: "Pixel 8" }, "cancelled"],
      [{ state: "ended", phase: "cancelled", reason: "attempts", name: null }, "attempts"],
      [{ state: "ended", phase: "cancelled", reason: "linkLost", name: null }, "linkLost"],
      [{ state: "ended", phase: "failed", reason: "internal", name: "Pixel 8" }, "failed"],
      // Annullata da questo computer (AD-070).
      [{ state: "ended", phase: "cancelled", reason: "cancelled", name: null }, "cancelledHere"],
      // Il conflitto senza la voce che lo causa non si fa vedere.
      [{ state: "ended", phase: "failed", reason: "alreadyPaired", name: "Pixel 8" }, "failed"],
      // Un motivo che non si riconosce è un guasto, non una storia inventata.
      [{ state: "ended", phase: "cancelled", reason: "internal", name: null }, "failed"],
      [{ state: "ended", phase: "cancelled", reason: null, name: null }, "failed"],
      [{ state: "ended", phase: "failed", reason: null, name: null }, "failed"],
    ];
    for (const [view, key] of cases) {
      expect(outcomeOf(view as Extract<PairingView, { state: "confirmed" | "ended" }>).key, JSON.stringify(view)).toBe(key);
    }
    // Il nome del telefono resta con l'esito.
    expect(outcomeOf({ state: "ended", phase: "cancelled", reason: "localConfirmation", name: "Pixel 8" }).name).toBe("Pixel 8");
    // Il conflitto con una voce attiva la nomina (AD-070).
    const conflict = { controllerId: "1f2e3d4c5b6a79881f2e3d4c5b6a7988", name: "Fabio's iPhone" };
    expect(
      outcomeOf({ state: "ended", phase: "failed", reason: "alreadyPaired", name: "Pixel 8", conflict }),
    ).toEqual({ key: "alreadyPaired", name: "Pixel 8", conflict });
  });
});
