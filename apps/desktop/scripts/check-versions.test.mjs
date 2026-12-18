// Prove della parte pura di `check-versions.mjs` e del lettore minimale di
// TOML (DA7a): le quattro versioni allineate, una diversa, un tag che non
// corrisponde, un posto che non si legge e, sul repository vero, che le
// quattro versioni coincidono.

import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

import { Failure } from "./lib/cli.mjs";
import { tableVersion } from "./lib/toml.mjs";
import {
  SEMVER,
  commonVersion,
  compareVersions,
  readVersions,
  tagProblem,
  versionSources,
} from "./lib/versions.mjs";
import { repoDir } from "./lib/workspace.mjs";

const BASE = "0.2.0";

// Un repository di prova con le quattro versioni, tutte a `BASE`: `versions`
// ne cambia una, `texts` sostituisce il testo intero di un posto.
function repository(t, versions = {}, texts = {}) {
  const root = mkdtempSync(join(tmpdir(), "totum-check-versions-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const tauri = join(root, "apps", "desktop", "src-tauri");
  mkdirSync(tauri, { recursive: true });
  writeFileSync(
    join(root, "Cargo.toml"),
    texts.workspace ?? `[workspace.package]\nversion = "${versions.workspace ?? BASE}"\n`,
  );
  writeFileSync(
    join(tauri, "Cargo.toml"),
    texts.desktop ?? `[package]\nname = "totum-desktop"\nversion = "${versions.desktop ?? BASE}"\n`,
  );
  writeFileSync(
    join(tauri, "tauri.conf.json"),
    texts.tauri ?? `{"productName": "Totum", "version": "${versions.tauri ?? BASE}"}`,
  );
  writeFileSync(
    join(tauri, "..", "package.json"),
    texts.npm ?? `{"name": "totum-desktop", "version": "${versions.npm ?? BASE}"}`,
  );
  return root;
}

test("le quattro versioni coincidono", (t) => {
  const root = repository(t);
  const places = readVersions(root);
  assert.deepEqual(
    places.map((place) => [place.key, place.version, place.problem]),
    [
      ["workspace", "0.2.0", null],
      ["desktop", "0.2.0", null],
      ["tauri", "0.2.0", null],
      ["npm", "0.2.0", null],
    ],
  );
  assert.deepEqual(compareVersions(places), { version: "0.2.0", problems: [] });
  assert.equal(commonVersion(root), "0.2.0");
  assert.equal(versionSources(root).length, 4);
});

test("una versione diversa è un problema che nomina i quattro posti", (t) => {
  const root = repository(t, { desktop: "0.2.1" });
  const result = compareVersions(readVersions(root));
  assert.equal(result.version, null);
  assert.deepEqual(result.problems, [
    'le versioni non coincidono: workspace "0.2.0", desktop "0.2.1", tauri "0.2.0", npm "0.2.0"',
  ]);
  assert.throws(
    () => commonVersion(root),
    (error) =>
      error instanceof Failure && error.code === 1 && /non coincidono/.test(error.message),
  );
});

test("un posto che non si legge è un problema, mai una versione letta male", (t) => {
  const inherited = readVersions(
    repository(t, {}, { desktop: '[package]\nname = "totum-desktop"\nversion.workspace = true\n' }),
  );
  assert.match(inherited[1].problem, /eredita/);
  const missing = readVersions(
    repository(t, {}, { tauri: '{"productName": "Totum"}' }),
  );
  assert.match(missing[2].problem, /"version" manca/);
  const broken = readVersions(repository(t, {}, { npm: "non è JSON" }));
  assert.match(broken[3].problem, /non si legge come JSON/);
  const short = readVersions(repository(t, { tauri: "1.0" }));
  assert.equal(short[2].version, null);
  assert.match(short[2].problem, /non è una versione semantica/);
  for (const places of [inherited, missing, broken, short]) {
    const result = compareVersions(places);
    assert.equal(result.version, null);
    assert.equal(result.problems.length, 1);
  }
});

test("un tag è v seguito dalla versione", () => {
  assert.equal(tagProblem("v0.2.0", "0.2.0"), null);
  assert.equal(tagProblem("v0.2.0-beta.1", "0.2.0-beta.1"), null);
  assert.match(tagProblem("0.2.0", "0.2.0"), /non è "v" seguito/);
  assert.match(tagProblem("v0.2.1", "0.2.0"), /non è "v" seguito/);
  assert.match(tagProblem("release-0.2.0", "0.2.0"), /non è "v" seguito/);
});

test("una versione semantica, senza il v del tag", () => {
  for (const version of ["0.1.0", "10.20.30", "1.2.3-beta.1", "1.2.3-rc.1+build.5"]) {
    assert.ok(SEMVER.test(version), version);
  }
  for (const version of ["1.0", "01.0.0", "1.0.0-", "v1.0.0", "1.0.0-01", ""]) {
    assert.ok(!SEMVER.test(version), version);
  }
});

test("il repository vero ha le quattro versioni allineate", () => {
  const places = readVersions();
  assert.deepEqual(
    places.map((place) => place.key),
    ["workspace", "desktop", "tauri", "npm"],
  );
  for (const place of places) {
    assert.equal(place.problem, null, place.file);
    assert.ok(place.file.startsWith(repoDir), place.file);
  }
  assert.equal(compareVersions(places).version, places[0].version);
});

test("il lettore minimale di TOML", () => {
  const cargo = [
    "[workspace]",
    'members = ["crates/one", "crates/two"]',
    'exclude = ["apps/desktop/src-tauri"]',
    "",
    "[workspace.package] # il commento non conta",
    'version = "0.1.0" # e questo nemmeno',
    'edition = "2024"',
    "",
    "[profile.release]",
    "lto = true",
    'version = "9.9.9"',
  ].join("\n");
  assert.deepEqual(tableVersion(cargo, "workspace.package"), { version: "0.1.0" });
  assert.deepEqual(tableVersion(cargo, "profile.release"), { version: "9.9.9" });
  assert.deepEqual(
    tableVersion('[workspace.package]\r\nversion = "0.1.0"\r\n', "workspace.package"),
    { version: "0.1.0" },
  );
  assert.deepEqual(
    tableVersion("[ workspace . package ]\n\"version\" = '1.2.3'", "workspace.package"),
    { version: "1.2.3" },
  );
  assert.deepEqual(
    tableVersion('[workspace.package]\nversion = "0.1.0#1"', "workspace.package"),
    { version: "0.1.0#1" },
  );
  // Una stringa su più righe non è codice: non apre tabelle né dichiara nulla.
  const literal = [
    "[workspace.package]",
    "notes = '''",
    "[package]",
    "'''",
    'version = "0.1.0"',
  ].join("\n");
  assert.deepEqual(tableVersion(literal, "workspace.package"), { version: "0.1.0" });
  const basic = [
    "[workspace]",
    'description = """',
    "[workspace.package]",
    'version = "9.9.9"',
    '"""',
    "[workspace.package]",
    'version = "0.1.0"',
  ].join("\n");
  assert.deepEqual(tableVersion(basic, "workspace.package"), { version: "0.1.0" });
  // I modi in cui la versione non si legge.
  assert.match(tableVersion("[package]\nversion.workspace = true", "package").problem, /eredita/);
  assert.match(tableVersion("[package]\nversion = 3", "package").problem, /non è una stringa/);
  assert.match(
    tableVersion('[package]\nname = "x"\n[[bin]]\nname = "y"\nversion = "1"', "package").problem,
    /non ha "version"/,
  );
  assert.match(tableVersion('[package]\nname = "x"', "package").problem, /non ha "version"/);
  assert.match(tableVersion('[lib]\nname = "x"', "package").problem, /manca la tabella/);
});
