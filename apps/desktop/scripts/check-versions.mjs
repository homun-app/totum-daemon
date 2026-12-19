#!/usr/bin/env node
// Le quattro versioni che devono coincidere (DA7a): `[workspace.package]` del
// `Cargo.toml` della radice, `Cargo.toml` dell'applicazione, `version` di
// `tauri.conf.json` e `version` di `package.json`. La riga di comando:
//
//   node scripts/check-versions.mjs                 # le confronta
//   node scripts/check-versions.mjs --tag v1.2.3    # e verifica il tag
//   node scripts/check-versions.mjs --print         # stampa la versione
//
// Uscita 0 se coincidono (e il tag corrisponde), 1 altrimenti, 2 per uso
// scorretto. La parte che legge e confronta sta in `lib/versions.mjs` ed è
// provata da `check-versions.test.mjs`.

import { relative } from "node:path";

import { Failure, parseArguments, runScript, showUsage } from "./lib/cli.mjs";
import { compareVersions, readVersions, tagProblem } from "./lib/versions.mjs";
import { repoDir } from "./lib/workspace.mjs";

const USAGE = `Uso: node scripts/check-versions.mjs [--tag <tag>] [--print]
  --tag <tag>  verifica che il tag sia "v" seguito dalla versione
  --print      stampa la sola versione comune`;

const OPTIONS = {
  "--tag": { name: "tag", value: true },
  "--print": { name: "print" },
};

function main(argv, usage) {
  const options = parseArguments(argv, OPTIONS);
  if (options.help) {
    showUsage(usage);
    return;
  }
  const places = readVersions(repoDir);
  const result = compareVersions(places);
  const problems = [...result.problems];
  if (result.version !== null && options.tag !== undefined) {
    const problem = tagProblem(options.tag, result.version);
    if (problem !== null) problems.push(problem);
  }
  if (problems.length > 0) throw new Failure(problems.join("\n"));
  if (options.print) {
    process.stdout.write(`${result.version}\n`);
    return;
  }
  for (const place of places) {
    const file = relative(repoDir, place.file);
    console.log(`${place.version}  ${file} (${place.label})`);
  }
  console.log(`Le quattro versioni coincidono: ${result.version}`);
  if (options.tag !== undefined) {
    console.log(`Il tag ${options.tag} corrisponde alla versione ${result.version}`);
  }
}

runScript("check-versions", USAGE, main);
