// Prove della parte pura di `release-notes.mjs` (DA7c): l'ordine di precedenza
// di semver, le regole di un documento di note, la concordanza fra le due
// lingue, il controllo prima di un rilascio e la sezione in Markdown — su
// documenti di prova e sul repository vero.

import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

import { Failure } from "./lib/cli.mjs";
import {
  AGENTS,
  KINDS,
  LANGUAGES,
  checkNotes,
  compareVersions,
  isCalendarDate,
  notesDirectory,
  parityProblems,
  problemsOf,
  releaseSection,
} from "./lib/release-notes.mjs";
import { commonVersion } from "./lib/versions.mjs";

const item = (kind, title, agent = undefined) =>
  agent === undefined ? { kind, title, text: `Testo di ${title}` } : { kind, title, text: `Testo di ${title}`, agent };

const release = (version, items, date = "2026-12-19") => ({
  version,
  date,
  summary: `Riassunto di ${version}`,
  items,
});

const document = (releases) => ({ schemaVersion: 1, releases });

// Una cartella di note di prova con le due lingue; `it` è l'inglese quando
// manca.
function notes(t, { en, it = en }) {
  const directory = mkdtempSync(join(tmpdir(), "totum-release-notes-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  mkdirSync(directory, { recursive: true });
  writeFileSync(join(directory, "en.json"), typeof en === "string" ? en : JSON.stringify(en));
  if (it !== null) writeFileSync(join(directory, "it.json"), typeof it === "string" ? it : JSON.stringify(it));
  return directory;
}

test("la precedenza è quella di semver 2.0.0", () => {
  const ordered = [
    "1.0.0-alpha",
    "1.0.0-alpha.1",
    "1.0.0-alpha.beta",
    "1.0.0-beta",
    "1.0.0-beta.2",
    "1.0.0-beta.11",
    "1.0.0-rc.1",
    "1.0.0",
    "1.0.1",
    "1.1.0",
    "2.0.0",
    "10.0.0",
  ];
  for (const pair of ordered.slice(1).entries()) {
    assert.ok(compareVersions(pair[1], ordered[pair[0]]) > 0, `${pair[1]} > ${ordered[pair[0]]}`);
    assert.ok(compareVersions(ordered[pair[0]], pair[1]) < 0, `${ordered[pair[0]]} < ${pair[1]}`);
  }
  assert.equal(compareVersions("1.2.3", "1.2.3"), 0);
  assert.equal(compareVersions("1.2.3+build.7", "1.2.3"), 0);
  assert.ok(compareVersions("1.0.0-1", "1.0.0-alpha") < 0, "i numeri vengono prima delle lettere");
  assert.ok(compareVersions("1.0.0-alpha", "1.0.0-alpha.0") < 0, "la lista più corta viene prima");
  assert.ok(compareVersions("1.0.0-beta.10", "1.0.0-beta.2") > 0);
  assert.ok(compareVersions("1.0.0-beta.2", "1.0.0-rc.1") < 0);
});

test("una data di calendario, con gli anni bisestili", () => {
  for (const date of ["2026-12-19", "2024-02-29", "2000-02-29", "2026-04-30", "1999-01-01"]) {
    assert.equal(isCalendarDate(date), true, date);
  }
  for (const date of ["2026-13-01", "2026-00-10", "2026-02-30", "2023-02-29", "2026-12-00", "19-12-2026", "2026-1-5", "domenica", "", "2026-12-19 "]) {
    assert.equal(isCalendarDate(date), false, date);
  }
});

test("un documento in ordine non ha problemi, e nomina ciò che non va", () => {
  const good = document([
    release("1.1.0", [item("integration", "ZCode", "zcode"), item("feature", "Notifiche"), item("fix", "Porta")]),
    release("1.0.0", []),
    release("1.0.0-rc.1", [item("fix", "Candidato")], "2026-11-01"),
  ]);
  assert.deepEqual(problemsOf(good, "en.json"), []);

  // Lo schema: non si interpreta.
  assert.deepEqual(problemsOf({ schemaVersion: 2, releases: [] }, "en.json"), [
    'en.json: lo schema è 2, non 1',
  ]);
  assert.deepEqual(problemsOf({ releases: [] }, "en.json"), ['en.json: lo schema è undefined, non 1']);
  assert.deepEqual(problemsOf([], "en.json"), ["en.json: non è un oggetto"]);
  assert.deepEqual(problemsOf({ schemaVersion: 1 }, "en.json"), ['en.json: "releases" non è una lista']);
  assert.deepEqual(problemsOf({ schemaVersion: 1, releases: [], notes: "x" }, "en.json"), [
    'en.json: campo sconosciuto "notes"',
  ]);

  // L'ordine, dal più recente, senza ripetizioni.
  assert.deepEqual(
    problemsOf(document([release("1.0.0", []), release("1.1.0", [])]), "en.json"),
    ["en.json: release 1.1.0 non viene dopo 1.0.0"],
  );
  assert.deepEqual(
    problemsOf(document([release("1.0.0", []), release("1.0.0+build", [])]), "en.json"),
    ["en.json: release 1.0.0+build non viene dopo 1.0.0"],
  );
  // Il pre-rilascio viene prima della versione: l'ordine inverso è giusto.
  assert.deepEqual(
    problemsOf(document([release("1.0.0", []), release("1.0.0-beta.1", [])]), "en.json"),
    [],
  );
  assert.deepEqual(
    problemsOf(document([release("1.0.0-beta.1", []), release("1.0.0", [])]), "en.json"),
    ["en.json: release 1.0.0 non viene dopo 1.0.0-beta.1"],
  );
  assert.deepEqual(problemsOf(document([release("1.0", [])]), "en.json"), [
    "en.json: release 0: la versione non è semantica",
  ]);

  // Le date, i testi e l'agente.
  assert.deepEqual(problemsOf(document([release("1.0.0", [], "2026-02-30")]), "en.json"), [
    'en.json: release 1.0.0: "2026-02-30" non è una data di calendario (YYYY-MM-DD)',
  ]);
  assert.deepEqual(
    problemsOf(document([{ version: "1.0.0", date: "2026-12-19", summary: " ", items: [] }]), "en.json"),
    ["en.json: release 1.0.0: il riassunto è vuoto"],
  );
  assert.deepEqual(
    problemsOf(document([release("1.0.0", [{ kind: "fix", title: "t", text: " " }])]), "en.json"),
    ["en.json: release 1.0.0: voce 0: il testo è vuoto"],
  );
  assert.deepEqual(
    problemsOf(document([release("1.0.0", [{ kind: "change", title: "t", text: "x" }])]), "en.json"),
    ['en.json: release 1.0.0: voce 0: genere "change" sconosciuto'],
  );
  assert.deepEqual(
    problemsOf(document([release("1.0.0", [item("integration", "Codex", "codex")])]), "en.json"),
    ['en.json: release 1.0.0: voce 0: agente "codex" fuori dalla tabella chiusa'],
  );
  assert.deepEqual(
    problemsOf(document([release("1.0.0", [item("feature", "Notifiche", "zcode")])]), "en.json"),
    ["en.json: release 1.0.0: voce 0: soltanto un'integrazione può avere l'agente"],
  );
  assert.deepEqual(
    problemsOf(document([release("1.0.0", [{ kind: "fix", title: "t", text: "x", note: "y" }])]), "en.json"),
    ['en.json: release 1.0.0: voce 0: campo sconosciuto "note"'],
  );
  assert.deepEqual(problemsOf(document([release("1.0.0", "nessuna")]), "en.json"), [
    'en.json: release 1.0.0: "items" non è una lista',
  ]);
  assert.deepEqual(problemsOf(document([null]), "en.json"), ["en.json: release 0: non è un oggetto"]);
  assert.deepEqual(problemsOf(document([release("1.0.0", ["x"])]), "en.json"), [
    "en.json: release 1.0.0: voce 0: non è un oggetto",
  ]);
  assert.deepEqual(KINDS, ["integration", "feature", "fix"]);
  assert.deepEqual(AGENTS, ["claude-code", "zcode"]);
  assert.deepEqual(LANGUAGES, ["en", "it"]);
});

test("le due lingue devono raccontare le stesse versioni allo stesso modo", () => {
  const en = document([release("1.1.0", [item("integration", "ZCode", "zcode"), item("fix", "Porta")]), release("1.0.0", [item("feature", "A")])]);
  const same = document([
    { ...release("1.1.0", [item("integration", "ZCode", "zcode"), item("fix", "Porta")]), summary: "Riassunto" },
    release("1.0.0", [item("feature", "B")]),
  ]);
  assert.deepEqual(parityProblems(en, same, "it.json"), []);
  // Altre versioni, un'altra data, voci che cambiano.
  assert.deepEqual(
    parityProblems(en, document([release("1.0.0", [item("feature", "A")])]), "it.json"),
    ["it.json: le due lingue non hanno le stesse versioni nello stesso ordine"],
  );
  assert.deepEqual(
    parityProblems(
      en,
      document([
        release("1.1.0", [item("integration", "ZCode", "zcode"), item("fix", "Porta")], "2026-12-20"),
        release("1.0.0", [item("feature", "A")]),
      ]),
      "it.json",
    ),
    ["it.json: release 1.1.0: la data cambia fra le lingue"],
  );
  assert.deepEqual(
    parityProblems(en, document([release("1.1.0", [item("feature", "ZCode", "zcode"), item("fix", "Porta")]), release("1.0.0", [item("feature", "A")])]), "it.json"),
    ["it.json: release 1.1.0: le voci cambiano di numero, genere o agente fra le lingue"],
  );
  assert.deepEqual(
    parityProblems(en, document([release("1.1.0", [item("fix", "Porta")]), release("1.0.0", [item("feature", "A")])]), "it.json"),
    ["it.json: release 1.1.0: le voci cambiano di numero, genere o agente fra le lingue"],
  );
  // Una lingua senza documento non si confronta.
  assert.deepEqual(parityProblems(en, null, "it.json"), [
    "it.json: le due lingue non hanno le stesse versioni nello stesso ordine",
  ]);
});

test("prima di un rilascio la versione che esce è la prima, con le sue voci, in entrambe le lingue", (t) => {
  const en = document([release("1.1.0", [item("feature", "A")]), release("1.0.0", [item("fix", "b")])]);
  const directory = notes(t, { en });
  assert.deepEqual(checkNotes({ version: "1.1.0", directory }), []);
  assert.deepEqual(checkNotes({ directory }), []);
  // Un'altra versione al primo posto, oppure una senza voci.
  assert.deepEqual(checkNotes({ version: "1.2.0", directory }), [
    'la prima release è "1.1.0", non 1.2.0',
  ]);
  assert.deepEqual(checkNotes({ version: "1.0.0", directory }), [
    'la prima release è "1.1.0", non 1.0.0',
  ]);
  const empty = notes(t, { en: document([release("1.1.0", []), release("1.0.0", [])]) });
  assert.deepEqual(checkNotes({ version: "1.1.0", directory: empty }), [
    "la release 1.1.0 non ha voci: le note si scrivono nella PR che prepara il rilascio",
  ]);
  // Una lingua che manca è un problema: le note si scrivono in entrambe.
  const only = notes(t, { en, it: null });
  const missing = checkNotes({ directory: only });
  assert.equal(missing.length, 1);
  assert.match(missing[0], /it\.json: non si legge come JSON/);
  // Una lingua che non vale, o che racconta altro.
  const broken = notes(t, { en, it: "{" });
  assert.equal(checkNotes({ directory: broken }).length, 1);
  const other = notes(t, { en, it: document([release("1.1.0", [item("fix", "Altro")])]) });
  assert.deepEqual(checkNotes({ directory: other }), [
    "it.json rispetto a en.json: le due lingue non hanno le stesse versioni nello stesso ordine",
  ]);
  // Senza l'inglese valido non c'è nulla da confrontare: lo si dice e basta.
  const untranslated = notes(t, { en: "{", it: document([release("1.1.0", [])]) });
  assert.equal(checkNotes({ directory: untranslated }).length, 1);
  // Senza versioni non c'è una prima release.
  const nothing = notes(t, { en: document([]), it: document([]) });
  assert.deepEqual(checkNotes({ version: "1.1.0", directory: nothing }), [
    'la prima release è undefined, non 1.1.0',
  ]);
});

test("la sezione di una versione è Markdown, raggruppata per genere", (t) => {
  const en = document([
    release("1.1.0", [item("integration", "ZCode", "zcode"), item("feature", "Notifiche"), item("fix", "Porta"), item("fix", "Avvio")]),
    release("1.0.0", [item("feature", "A")]),
  ]);
  const directory = notes(t, { en });
  assert.equal(
    releaseSection("1.1.0", { directory }),
    [
      "Riassunto di 1.1.0",
      "",
      "## Integrations",
      "",
      "- **ZCode** — Testo di ZCode",
      "",
      "## Features",
      "",
      "- **Notifiche** — Testo di Notifiche",
      "",
      "## Fixes",
      "",
      "- **Porta** — Testo di Porta",
      "- **Avvio** — Testo di Avvio",
      "",
    ].join("\n"),
  );
  // Le sezioni vuote non ci sono.
  assert.equal(
    releaseSection("1.0.0", { directory }),
    "Riassunto di 1.0.0\n\n## Features\n\n- **A** — Testo di A\n",
  );
  // La versione o la lingua che mancano sono un errore atteso.
  const missing = releaseSection.bind(null, "9.9.9", { directory });
  assert.throws(missing, (error) => error instanceof Failure && /la release 9\.9\.9 non c'è/.test(error.message));
  const language = releaseSection.bind(null, "1.1.0", { directory, language: "de" });
  assert.throws(language, (error) => error instanceof Failure && /non si legge come JSON/.test(error.message));
});

test("il repository vero: le note in ordine in entrambe le lingue, la prima è la versione del workspace", () => {
  assert.deepEqual(checkNotes({ directory: notesDirectory }), []);
  assert.deepEqual(checkNotes({ version: commonVersion(), directory: notesDirectory }), []);
  assert.deepEqual(checkNotes({ version: "999.0.0", directory: notesDirectory }), [
    `la prima release è "${commonVersion()}", non 999.0.0`,
  ]);
  // La sezione inglese comincia col riassunto e nomina ogni voce.
  const section = releaseSection(commonVersion(), { directory: notesDirectory });
  const english = JSON.parse(readFileSync(join(notesDirectory, "en.json"), "utf8"));
  assert.ok(section.startsWith(`${english.releases[0].summary}\n\n`));
  for (const item of english.releases[0].items) {
    assert.ok(section.includes(`- **${item.title}** — ${item.text}`), item.title);
  }
  // In italiano la stessa struttura.
  const italian = releaseSection(commonVersion(), { directory: notesDirectory, language: "it" });
  const italianDocument = JSON.parse(readFileSync(join(notesDirectory, "it.json"), "utf8"));
  assert.ok(italian.startsWith(`${italianDocument.releases[0].summary}\n\n`));
});
