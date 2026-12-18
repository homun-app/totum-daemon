import { describe, expect, it } from "vitest";

// `scripts/vitest-global-setup.mjs` fissa il fuso di tutta la suite in UTC:
// le attese con le ore sono quelle. Se questa prova fallisce, il fuso non è
// stato fissato, e sono le altre attese con le ore a sbagliare.
describe("ambiente delle prove", () => {
  it("gira in UTC, d'inverno come d'estate", () => {
    // Un fuso con l'ora legale non vale: l'offset è zero in gennaio e in luglio.
    expect(new Date(Date.UTC(2026, 0, 15, 12)).getTimezoneOffset()).toBe(0);
    expect(new Date(Date.UTC(2026, 6, 15, 12)).getTimezoneOffset()).toBe(0);
    expect(Intl.DateTimeFormat().resolvedOptions().timeZone).toBe("UTC");
  });
});
