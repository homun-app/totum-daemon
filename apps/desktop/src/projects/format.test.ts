import { describe, expect, it } from "vitest";
import type { TFunction } from "i18next";
import i18n from "../i18n";
import { running, stopped } from "../daemon/fixtures";
import { empty, full, listed, outside, twoAgents } from "./fixtures";
import { outsideNotes, unaddable } from "./format";

const t = i18n.t as unknown as TFunction;

const unset = { state: "error", kind: "stateAbsent", message: "" } as const;
const locked = { state: "error", kind: "stateLocked", message: "" } as const;

describe("letture dei progetti", () => {
  it("«Add…» è spento senza radice di stato oppure con l'elenco pieno, e nient'altro", () => {
    // Prima della lettura, col daemon fermo o in esecuzione: si può aggiungere.
    expect(unaddable(null, null)).toBeNull();
    expect(unaddable(stopped, null)).toBeNull();
    expect(unaddable(stopped, empty)).toBeNull();
    expect(unaddable(running(), listed)).toBeNull();
    // Un errore che non è la radice assente non spegne nulla.
    expect(unaddable(locked, empty)).toBeNull();
    // Senza radice di stato non c'è dove scrivere.
    expect(unaddable(unset, empty)).toBe("unset");
    // Al limite dei progetti l'aggiunta è spenta; senza radice vince quello.
    expect(unaddable(stopped, full)).toBe("full");
    expect(unaddable(running(), full)).toBe("full");
    expect(unaddable(unset, full)).toBe("unset");
  });

  it("l'avviso nomina l'agente con il suo nome e la radice che osserva, una riga per agente", () => {
    expect(outsideNotes([], t)).toEqual([]);
    expect(outsideNotes(outside.outside, t)).toEqual([
      "Claude Code can't start from this folder: it only sees /Users/fabio.",
    ]);
    expect(outsideNotes(twoAgents.outside, t)).toEqual([
      "Claude Code can't start from this folder: it only sees /Users/fabio.",
      "ZCode can't start from this folder: it only sees /Users/fabio.",
    ]);
    // Un agente che la pagina Agents non nomina resta col nome della voce.
    expect(outsideNotes([{ agent: "gemini-cli", root: "/Users/fabio/work" }], t)).toEqual([
      "gemini-cli can't start from this folder: it only sees /Users/fabio/work.",
    ]);
  });
});
