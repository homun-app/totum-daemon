import { describe, expect, it } from "vitest";
import { activePhone } from "./fixtures";
import type { SessionCounts } from "./types";
import {
  agentNote,
  countByState,
  formatFirstContact,
  groupHex,
  openCount,
  scopeOf,
  shortBuildId,
  tileTone,
  unobservedCount,
  waitingCount,
} from "./format";

const counts: SessionCounts = {
  total: 6,
  ended: 1,
  byState: [
    { state: "approval", count: 2 },
    { state: "input", count: 1 },
    { state: "working", count: 2 },
  ],
};

describe("letture dei dati del daemon", () => {
  it("contano le sessioni per stato e quelle che aspettano l'utente", () => {
    expect(countByState(counts, "approval")).toBe(2);
    expect(countByState(counts, "error")).toBe(0);
    // Approvazioni e domande; il lavoro e gli errori no.
    expect(waitingCount(counts)).toBe(3);
  });

  it("le sessioni non più osservate non contano fra le aperte (AD-071)", () => {
    expect(unobservedCount(counts)).toBe(0);
    expect(openCount(counts)).toBe(5);
    // Le tredici sessioni del feedback: sconosciute, non aperte.
    const stale: SessionCounts = {
      total: 15,
      ended: 1,
      byState: [
        { state: "unknown", count: 13 },
        { state: "working", count: 1 },
      ],
    };
    expect(unobservedCount(stale)).toBe(13);
    expect(openCount(stale)).toBe(1);
    // Un elenco incoerente non dà numeri negativi.
    expect(openCount({ total: 1, ended: 1, byState: [{ state: "unknown", count: 3 }] })).toBe(0);
  });

  it("mostrano dell'identificativo di build soltanto le prime otto cifre", () => {
    expect(shortBuildId("e3b0c44298fc1c149afbf4c8996fb924")).toBe("e3b0c442");
    expect(shortBuildId(null)).toBeNull();
  });

  it("raggruppano l'impronta a quattro caratteri", () => {
    expect(groupHex("a41c9e0733d2f810")).toBe("a41c 9e07 33d2 f810");
    expect(groupHex("0123")).toBe("0123");
  });

  it("leggono dove può agire un telefono", () => {
    expect(scopeOf(activePhone)).toEqual({ hub: true, projects: 0, sessions: 0, more: 0 });
    // Con l'hub nell'elenco il resto non si conta.
    expect(scopeOf({ ...activePhone, destinations: ["hub", "project:a"], destinationCount: 5 })).toEqual({
      hub: true,
      projects: 0,
      sessions: 0,
      more: 0,
    });
    expect(
      scopeOf({
        ...activePhone,
        destinations: ["project:a", "session:s1", "session:s2"],
        destinationCount: 7,
      }),
    ).toEqual({ hub: false, projects: 1, sessions: 2, more: 4 });
    expect(scopeOf({ ...activePhone, destinations: [], destinationCount: 0 })).toEqual({
      hub: false,
      projects: 0,
      sessions: 0,
      more: 0,
    });
  });

  it("leggono la nota di un agente", () => {
    const adapter = { name: "a", state: "ready" as const, generation: 3, consecutiveFailures: 0 };
    expect(agentNote(adapter)).toEqual({ key: "clean", count: 0 });
    // I fallimenti di fila vengono prima di tutto.
    expect(agentNote({ ...adapter, generation: 0, consecutiveFailures: 2 })).toEqual({
      key: "failures",
      count: 2,
    });
    expect(agentNote({ ...adapter, generation: 0 })).toEqual({ key: "notStarted", count: 0 });
    expect(agentNote({ ...adapter, generation: 1 })).toEqual({ key: "firstStart", count: 0 });
  });

  it("danno a ogni agente una piastrella stabile", () => {
    expect(tileTone("reference")).toBe(tileTone("reference"));
    const tones = new Set(["reference", "codex", "gemini", "claude-code", "zcode", "a", "b"].map(tileTone));
    for (const tone of tones) {
      expect(tone).toBeGreaterThanOrEqual(0);
      expect(tone).toBeLessThanOrEqual(4);
    }
    expect(tones.size).toBeGreaterThan(1);
  });

  it("scrivono la prima connessione come data breve, con l'anno se non è questo", () => {
    const now = Date.UTC(2026, 5, 1);
    expect(formatFirstContact(null, "en", now)).toBe("");
    expect(formatFirstContact(Date.UTC(2026, 11, 12, 12), "en", now)).toBe("Dec 12");
    expect(formatFirstContact(Date.UTC(2025, 11, 12, 12), "en", now)).toBe("Dec 12, 2025");
    expect(formatFirstContact(Date.UTC(2026, 11, 12, 12), "it", now)).toBe("12 dic");
  });
});
