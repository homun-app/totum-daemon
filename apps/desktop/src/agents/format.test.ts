import { describe, expect, it } from "vitest";
import { stopped } from "../daemon/fixtures";
import { claudeCode, connectedClaudeCode, connectedZCode, missingClaudeCode, runningWith, unavailable, unsupported, zcode } from "./fixtures";
import { agentAction, agentDetail, agentDot, agentState, groupChanges } from "./format";

describe("stato di una riga agente", () => {
  it("prima il sistema, poi la build, poi lo strumento", () => {
    // Il sistema che non ha l'adapter viene prima di ogni altra cosa.
    expect(agentState(unsupported("claude-code", "notOnWindows"), runningWith({ claudeCode: "ready" }))).toBe(
      "unsupportedWindows",
    );
    expect(agentState(unsupported("zcode", "notOnSystem"), null)).toBe("unsupportedSystem");
    // Una build senza il connettore non offre nulla, anche se lo strumento c'è.
    expect(agentState(unavailable, runningWith({ zcode: "ready" }))).toBe("unavailable");
    expect(agentAction("unavailable")).toBeNull();
    // Con il connettore: non trovato, oppure installato e non collegato.
    expect(agentState(missingClaudeCode, null)).toBe("notFound");
    expect(agentState(missingClaudeCode, stopped)).toBe("notFound");
    expect(agentState(claudeCode, null)).toBe("installed");
    expect(agentState(zcode, stopped)).toBe("installed");
  });

  it("collegato è chi ha la voce, e lo stato dell'adapter viene dal riepilogo dell'hub", () => {
    // Prima della prima risposta del processo la vista manca: la voce basta.
    expect(agentState(connectedClaudeCode, null)).toBe("connected");
    expect(agentState(connectedZCode, stopped)).toBe("connected");
    expect(agentState(connectedClaudeCode, runningWith({ claudeCode: "ready" }))).toBe("connected");
    expect(agentState(connectedZCode, runningWith({ zcode: "starting" }))).toBe("starting");
    expect(agentState(connectedZCode, runningWith({ zcode: ["backoff", 3] }))).toBe("waiting");
    // Anche con lo strumento sparito la voce resta finché non si scollega.
    expect(agentState({ ...connectedZCode, found: null }, stopped)).toBe("connected");
  });

  it("le azioni seguono lo stato: collegare, scollegare o niente", () => {
    expect(agentAction("installed")).toBe("connect");
    for (const state of ["connected", "starting", "waiting"] as const) {
      expect(agentAction(state), state).toBe("disconnect");
    }
    for (const state of ["unsupportedWindows", "unsupportedSystem", "unavailable", "notFound"] as const) {
      expect(agentAction(state), state).toBeNull();
    }
    // Il punto davanti allo stato: verde se collegato, ambra se aspetta.
    expect(agentDot("connected")).toBe("running");
    expect(agentDot("waiting")).toBe("pending");
    expect(agentDot("starting")).toBe("pending");
    expect(agentDot("installed")).toBeNull();
    expect(agentDot("notFound")).toBeNull();
  });

  it("il dettaglio dice ciò che si sa, senza dire pronto chi non lo è", () => {
    expect(agentDetail(claudeCode, null)).toEqual({ key: "installed" });
    expect(agentDetail(missingClaudeCode, null)).toEqual({ key: "notFound" });
    expect(agentDetail(unavailable, null)).toEqual({ key: "unavailable" });
    expect(agentDetail(unsupported("zcode", "notOnSystem"), null)).toEqual({ key: "notOnSystem" });
    expect(agentDetail(unsupported("claude-code", "notOnWindows"), null)).toEqual({ key: "notOnWindows" });
    // Con il daemon fermo l'adapter è soltanto abilitato.
    expect(agentDetail(connectedClaudeCode, stopped)).toEqual({ key: "enabled" });
    expect(agentDetail(connectedClaudeCode, null)).toEqual({ key: "enabled" });
    expect(agentDetail(connectedClaudeCode, runningWith({ claudeCode: "ready" }))).toEqual({ key: "ready" });
    expect(agentDetail(connectedZCode, runningWith({ zcode: "starting" }))).toEqual({ key: "starting" });
    expect(agentDetail(connectedZCode, runningWith({ zcode: ["backoff", 3] }))).toEqual({
      key: "failures",
      failures: 3,
    });
    // In attesa dopo una perdita, senza cadute di fila.
    expect(agentDetail(connectedZCode, runningWith({ zcode: ["backoff", 0] }))).toEqual({ key: "retry" });
  });
});

describe("modifiche esatte", () => {
  it("sono raggruppate per ciò che sono, nell'ordine in cui avvengono", () => {
    expect(groupChanges(claudeCode.connect)).toEqual([
      {
        kind: "command",
        texts: [
          "/opt/homebrew/bin/claude plugin marketplace add \"/Users/fabio/Library/Application Support/com.homun.totum/claude-marketplace\" --json",
          "/opt/homebrew/bin/claude plugin install totum@totum-local --scope user --json",
        ],
      },
      {
        kind: "file",
        texts: [
          "/Users/fabio/Library/Application Support/com.homun.totum/claude-marketplace/.claude-plugin/marketplace.json",
          "/Users/fabio/Library/Application Support/com.homun.totum/claude-marketplace/totum/.claude-plugin/plugin.json",
          "/Users/fabio/Library/Application Support/com.homun.totum/claude-marketplace/totum/hooks/hooks.json",
          "/Users/fabio/Library/Application Support/com.homun.totum/claude-marketplace/totum/bin/totum-claude-hook",
          "/Users/fabio/Library/Application Support/com.homun.totum/claude-marketplace/totum/totum-hook.socket",
        ],
      },
      { kind: "adapter", texts: claudeCode.connect.slice(7).map((change) => change.text) },
    ]);
    expect(groupChanges(zcode.connect)).toEqual([{ kind: "adapter", texts: [zcode.connect[0]?.text] }]);
    expect(groupChanges(connectedClaudeCode.disconnect).map((group) => group.kind)).toEqual([
      "command",
      "removal",
    ]);
    expect(groupChanges(connectedZCode.disconnect)).toEqual([
      { kind: "removal", texts: [zcode.connect[0]?.text] },
    ]);
    expect(groupChanges([])).toEqual([]);
    // L'ordine è quello delle categorie, non quello ricevuto.
    expect(
      groupChanges([
        { kind: "adapter", text: "a" },
        { kind: "removal", text: "r" },
        { kind: "file", text: "f" },
      ]).map((group) => group.kind),
    ).toEqual(["file", "adapter", "removal"]);
  });
});
