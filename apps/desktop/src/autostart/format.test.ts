import { describe, expect, it } from "vitest";
import {
  claudeCode,
  connectedZCode,
  missingClaudeCode,
  unavailableRows,
  zcode,
} from "../agents/fixtures";
import { connectable, joinNames, notes } from "./format";
import {
  bundled,
  development,
  failed,
  foreign,
  legacy,
  off,
  on,
  partial,
  requiresApproval,
} from "./fixtures";

describe("letture dell'avvio al login", () => {
  it("le righe sotto l'interruttore vengono dallo stato letto", () => {
    expect(notes(off)).toEqual([]);
    expect(notes(on)).toEqual([]);
    expect(notes(partial)).toEqual([{ key: "partial" }]);
    expect(notes(development)).toEqual([{ key: "notInBundle" }]);
    expect(notes(requiresApproval)).toEqual([{ key: "requiresApproval" }]);
    // La riparazione viene prima, poi le diagnosi: quella dell'applicazione e
    // poi quella del daemon.
    expect(foreign.app.state).toBe("incompatible");
    const detail = foreign.app.state === "incompatible" ? foreign.app.detail : "";
    expect(notes(foreign)).toEqual([
      { key: "partial" },
      { key: "incompatible", detail },
    ]);
    expect(notes(failed)).toEqual([
      {
        key: "failed",
        error: { kind: "platform", message: "protezione non verificabile: xattr" },
      },
    ]);
    // Gli avvisi senza dettagli una volta sola; le diagnosi tutte.
    const twice: typeof off = {
      enabled: true,
      partial: true,
      daemon: { state: "incompatible", detail: "daemon" },
      app: { state: "incompatible", detail: "app" },
      stopsDaemon: false,
    };
    expect(notes(twice)).toEqual([
      { key: "partial" },
      { key: "incompatible", detail: "app" },
      { key: "incompatible", detail: "daemon" },
    ]);
    const unsupported: typeof off = {
      enabled: false,
      partial: false,
      daemon: { state: "unavailable", reason: "unsupportedSystem" },
      app: { state: "unavailable", reason: "unsupportedSystem" },
      stopsDaemon: false,
    };
    expect(notes(unsupported)).toEqual([{ key: "unsupportedSystem" }]);
    // L'elemento di avvio di una versione precedente (DA7e) è un'impostazione
    // parziale, e la riga lo dice col suo percorso.
    expect(legacy.partial).toBe(true);
    expect(legacy.enabled).toBe(true);
    const path = legacy.daemon.state === "legacy" ? legacy.daemon.detail : "";
    expect(notes(legacy)).toEqual([{ key: "partial" }, { key: "legacy", detail: path }]);
    // La didascalia dell'interruttore viene dallo stato, non dal sistema
    // presumevole: la dà la registrazione del daemon, e soltanto in pacchetto.
    expect([off, on, partial, development, requiresApproval, foreign, failed].map((view) => view.stopsDaemon)).toEqual(
      [false, false, false, false, false, false, false],
    );
    expect(bundled.stopsDaemon).toBe(true);
    expect(legacy.stopsDaemon).toBe(true);
  });

  it("sono collegabili gli agenti trovati, disponibili e non ancora collegati", () => {
    expect(connectable(null)).toEqual([]);
    expect(connectable([claudeCode, zcode])).toEqual([claudeCode, zcode]);
    expect(connectable([connectedZCode])).toEqual([]);
    expect(connectable([missingClaudeCode])).toEqual([]);
    expect(connectable(unavailableRows)).toEqual([]);
  });

  it("i nomi si uniscono con la congiunzione della lingua", () => {
    expect(joinNames([], "and")).toBe("");
    expect(joinNames(["Claude Code"], "and")).toBe("Claude Code");
    expect(joinNames(["Claude Code", "ZCode"], "and")).toBe("Claude Code and ZCode");
    expect(joinNames(["Claude Code", "ZCode"], "e")).toBe("Claude Code e ZCode");
    expect(joinNames(["A", "B", "C"], "and")).toBe("A, B and C");
  });
});
