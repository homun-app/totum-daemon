// Le note di rilascio del pacchetto (DA7c), quelle vere: le due lingue hanno lo
// stesso insieme di versioni, e la prima è quella dell'applicazione. Le regole
// della forma e dell'ordine le provano il processo Rust — che legge gli stessi
// file incorporati — e `scripts/release-notes.mjs` prima di un rilascio; qui
// ciò che la webview vede: due lingue che raccontano le stesse versioni.

import { describe, expect, it } from "vitest";
import english from "../../src-tauri/resources/release-notes/en.json";
import italian from "../../src-tauri/resources/release-notes/it.json";
import { version } from "../../package.json";
import type { AgentId } from "../agents/types";
import type { ItemKind, ReleaseView } from "./types";

type Release = ReleaseView & { summary: string };
type Notes = { schemaVersion: number; releases: Release[] };

const parsed = (document: unknown): Notes => document as Notes;
const englishNotes = parsed(english);
const italianNotes = parsed(italian);

const KINDS: readonly ItemKind[] = ["integration", "feature", "fix"];
const AGENTS: readonly AgentId[] = ["claude-code", "zcode"];

describe("note di rilascio del pacchetto", () => {
  it("sono un documento di schema 1, con almeno una versione, in entrambe le lingue", () => {
    for (const document of [englishNotes, italianNotes]) {
      expect(document.schemaVersion).toBe(1);
      expect(document.releases.length).toBeGreaterThan(0);
    }
  });

  it("la prima versione è quella dell'applicazione, e ha delle voci", () => {
    expect(englishNotes.releases[0]?.version).toBe(version);
    expect(italianNotes.releases[0]?.version).toBe(version);
    expect(englishNotes.releases[0]?.items.length ?? 0).toBeGreaterThan(0);
  });

  it("le due lingue hanno le stesse versioni, nello stesso ordine, descritte allo stesso modo", () => {
    expect(italianNotes.releases.map((release) => release.version)).toEqual(
      englishNotes.releases.map((release) => release.version),
    );
    for (const [one, other] of englishNotes.releases.map(
      (release, index) => [release, italianNotes.releases[index]] as const,
    )) {
      expect(other, one.version).toBeDefined();
      expect(other?.date, one.version).toBe(one.date);
      expect(other?.items.length, one.version).toBe(one.items.length);
      for (const [item, translation] of one.items.map((item, index) => [item, other?.items[index]] as const)) {
        // Stesso genere e stesso agente, dalla prima all'ultima versione...
        expect(translation?.kind, `${one.version} · ${item.title}`).toBe(item.kind);
        expect(translation?.agent ?? null, `${one.version} · ${item.title}`).toBe(item.agent ?? null);
        // ...mentre i testi sono nella propria lingua e mai vuoti.
        for (const text of [item.title, item.text, translation?.title ?? "", translation?.text ?? ""]) {
          expect(text.trim(), text).not.toBe("");
        }
      }
      expect(one.summary.trim(), one.version).not.toBe("");
      expect(other?.summary.trim(), one.version).not.toBe("");
    }
  });

  it("ogni voce ha un genere compreso, e l'agente — se c'è — è della tabella chiusa e solo di un'integrazione", () => {
    for (const document of [englishNotes, italianNotes]) {
      for (const release of document.releases) {
        for (const item of release.items) {
          expect(KINDS, item.title).toContain(item.kind);
          // Nel file l'agente c'è soltanto quando c'è: assente vale come `null`.
          const agent = item.agent ?? null;
          if (agent === null) {
            continue;
          }
          expect(AGENTS, item.title).toContain(agent);
          expect(item.kind, item.title).toBe("integration");
        }
      }
    }
  });
});
