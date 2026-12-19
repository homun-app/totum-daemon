import { afterEach, describe, expect, it } from "vitest";
import type { TFunction } from "i18next";
import {
  claudeCode,
  connectedClaudeCode,
  missingClaudeCode,
  runningWith,
  unavailable,
  unsupported,
  zcode,
} from "../agents/fixtures";
import { stopped } from "../daemon/fixtures";
import i18n from "../i18n";
import { claudeCode as claudeCodeItem, opencode, zcode as zcodeItem } from "./fixtures";
import { afterUpdate, firstRun, withoutNotes } from "./fixtures";
import { cardsOf, installedText, integrationState, releaseDate, subtitle } from "./format";
import type { WhatsNewView } from "./types";

const t = i18n.t as unknown as TFunction;

afterEach(async () => {
  await i18n.changeLanguage("en");
});

describe("scheda di un'integrazione", () => {
  it("trovata e non collegata: la pillola lo dice e c'è «Connect…»", () => {
    // Claude Code è sul computer e la voce non c'è: si collega da qui.
    expect(integrationState(claudeCodeItem, [claudeCode, zcode], stopped)).toBe("found");
    // Anche con il daemon in esecuzione.
    expect(integrationState(claudeCodeItem, [claudeCode, zcode], runningWith({}))).toBe("found");
  });

  it("collegata: la pillola lo dice e il pulsante sparisce, anche se l'adapter attende", () => {
    const rows = [connectedClaudeCode, zcode];
    expect(integrationState(claudeCodeItem, rows, runningWith({ claudeCode: "ready" }))).toBe("connected");
    // In attesa di un nuovo tentativo resta collegato.
    expect(integrationState(claudeCodeItem, rows, runningWith({ claudeCode: ["backoff", 3] }))).toBe(
      "connected",
    );
    // Con il daemon fermo dell'adapter si sa soltanto che è abilitato.
    expect(integrationState(claudeCodeItem, rows, stopped)).toBe("connected");
    // L'altra integrazione, non collegata, resta trovata.
    expect(integrationState(zcodeItem, rows, stopped)).toBe("found");
  });

  it("non installata: supportata, senza pulsante", () => {
    expect(integrationState(claudeCodeItem, [missingClaudeCode], stopped)).toBe("supported");
    expect(integrationState(claudeCodeItem, [missingClaudeCode], null)).toBe("supported");
  });

  it("senza stato né pulsante: un agente che questa build non collega, oppure righe non lette", () => {
    // Non c'è l'adapter su questo sistema, oppure i binari mancano.
    expect(
      integrationState(
        claudeCodeItem,
        [unsupported("claude-code", "notOnWindows")],
        stopped,
      ),
    ).toBeNull();
    expect(integrationState(zcodeItem, [unsupported("zcode", "notOnSystem")], stopped)).toBeNull();
    expect(integrationState(zcodeItem, [unavailable], stopped)).toBeNull();
    // Le righe non sono ancora lette.
    expect(integrationState(claudeCodeItem, null, stopped)).toBeNull();
    // Un'integrazione senza agente.
    expect(integrationState(opencode, [claudeCode], stopped)).toBeNull();
    // L'agente non è fra le righe.
    expect(integrationState(claudeCodeItem, [zcode], stopped)).toBeNull();
  });
});

describe("riassunto della pagina", () => {
  it("alla prima esecuzione è il riassunto della versione installata", () => {
    expect(subtitle(firstRun, t)).toBe(firstRun.summary);
    expect(subtitle(withoutNotes, t)).toBeNull();
  });

  it("dopo un aggiornamento conta le novità dall'ultimo, per genere e nel plurale", () => {
    expect(subtitle(afterUpdate, t)).toBe(
      "1 new integration, 1 new feature and 2 fixes since your last update.",
    );
    const base = afterUpdate.counts;
    const counting = (counts: WhatsNewView["counts"]): WhatsNewView => ({ ...afterUpdate, counts });
    expect(subtitle(counting({ ...base, features: 0, fixes: 0 }), t)).toBe(
      "1 new integration since your last update.",
    );
    expect(subtitle(counting({ ...base, integrations: 0, fixes: 0 }), t)).toBe(
      "1 new feature since your last update.",
    );
    expect(subtitle(counting({ ...base, fixes: 0 }), t)).toBe(
      "1 new integration and 1 new feature since your last update.",
    );
    expect(subtitle(counting({ ...base, integrations: 2, features: 2, fixes: 0 }), t)).toBe(
      "2 new integrations and 2 new features since your last update.",
    );
    expect(subtitle(counting({ ...base, integrations: 0, features: 0, fixes: 3 }), t)).toBe(
      "3 fixes since your last update.",
    );
    // Niente da contare: nessun riassunto.
    expect(subtitle(counting({ integrations: 0, features: 0, fixes: 0 }), t)).toBeNull();
    // Le schede sono integrazioni e funzioni; le correzioni restano nelle note.
    expect(cardsOf(firstRun, "integration").map((card) => card.title)).toEqual(["Claude Code", "ZCode"]);
    expect(cardsOf(firstRun, "feature").map((card) => card.title)).toEqual([
      "Pair a phone from the menu bar",
      "Diagnostics you can share",
    ]);
    expect(cardsOf(afterUpdate, "integration").map((card) => card.title)).toEqual(["OpenCode"]);
    expect(cardsOf(withoutNotes, "feature")).toEqual([]);
  });

  it("nell'altra lingua, con le sue forme plurali", async () => {
    await i18n.changeLanguage("it");
    expect(subtitle(afterUpdate, t)).toBe(
      "1 nuova integrazione, 1 nuova funzione e 2 correzioni dal tuo ultimo aggiornamento.",
    );
    const base = afterUpdate.counts;
    const counting = (counts: WhatsNewView["counts"]): WhatsNewView => ({ ...afterUpdate, counts });
    expect(subtitle(counting({ ...base, integrations: 2, fixes: 0 }), t)).toBe(
      "2 nuove integrazioni e 1 nuova funzione dal tuo ultimo aggiornamento.",
    );
    expect(subtitle(counting({ ...base, integrations: 0, features: 0 }), t)).toBe(
      "2 correzioni dal tuo ultimo aggiornamento.",
    );
  });
});

describe("forme del tempo", () => {
  it("la versione installata: oggi, oppure la data locale; senza data, niente", () => {
    const installed = Date.UTC(2026, 11, 19, 9, 12);
    expect(installedText(installed, t, "en", Date.UTC(2026, 11, 19, 18))).toBe("installed today");
    // La mezzanotte porta a un altro giorno.
    expect(installedText(installed, t, "en", Date.UTC(2026, 11, 20, 0, 0, 1))).toBe("installed Dec 19, 2026");
    expect(installedText(null, t, "en")).toBeNull();
  });

  it("il giorno di un rilascio non cambia col fuso, e una data strana resta com'è", () => {
    expect(releaseDate("2026-12-19", "en")).toBe("Dec 19, 2026");
    expect(releaseDate("2027-01-01", "en")).toBe("Jan 1, 2027");
    expect(releaseDate("domani", "en")).toBe("domani");
    expect(releaseDate("", "en")).toBe("");
    expect(releaseDate("2026-1-5", "en")).toBe("2026-1-5");
  });

  it("nell'altra lingua", async () => {
    await i18n.changeLanguage("it");
    const installed = Date.UTC(2026, 11, 19, 9, 12);
    expect(installedText(installed, t, "it", Date.UTC(2026, 11, 19, 18))).toBe("installato oggi");
    expect(installedText(installed, t, "it", Date.UTC(2026, 11, 20, 1))).toBe("installato il 19 dic 2026");
    expect(releaseDate("2026-12-19", "it")).toBe("19 dic 2026");
  });
});
