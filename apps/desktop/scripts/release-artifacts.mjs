#!/usr/bin/env node
// Gli artefatti del rilascio (DA7b): la chiave pubblica dell'updater, i
// pacchetti firmati di un sistema con i nomi che hanno nella release, le loro
// firme verificate e le somme di controllo. La riga di comando:
//
//   node scripts/release-artifacts.mjs --check-pubkey [--config <tauri.conf.json>]
//   node scripts/release-artifacts.mjs --list --os <sistema> --version <v> --root <cartella> [--target <triple>]
//   node scripts/release-artifacts.mjs --verify [--artifacts <file>] [--version <v>] [--config <tauri.conf.json>] [<file>…]
//   node scripts/release-artifacts.mjs --checksums --artifacts <file> --out <file>
//
// `--list` stampa in JSON gli artefatti di un sistema, che `--verify` e
// `--checksums` leggono con `--artifacts`; `--verify` accetta anche file
// singoli, ciascuno con la sua firma `<file>.sig`, e li verifica con
// `plugins.updater.pubkey` — è il controllo della chiave segreta prima di
// costruire, su un file di prova firmato sul momento — e, con `--version`,
// pretende che ogni firma dichiari quella versione. Uscita 0 se tutto c'è e
// verifica, 1 altrimenti, 2 per uso scorretto. La logica sta in
// `lib/release-artifacts.mjs`, con la verifica in `lib/minisign.mjs`, ed è
// provata da `release-artifacts.test.mjs`.

import { readFileSync, writeFileSync } from "node:fs";

import { Failure, parseArguments, runScript, showUsage } from "./lib/cli.mjs";
import {
  artifactsOfFiles,
  checksumsText,
  missingArtifacts,
  releaseArtifacts,
  updaterPublicKey,
  verifyArtifacts,
} from "./lib/release-artifacts.mjs";

const USAGE = `Uso: node scripts/release-artifacts.mjs --check-pubkey [--config <tauri.conf.json>]
       node scripts/release-artifacts.mjs --list --os <sistema> --version <v> --root <cartella> [--target <triple>]
       node scripts/release-artifacts.mjs --verify [--artifacts <file>] [--version <v>] [--config <tauri.conf.json>] [<file>…]
       node scripts/release-artifacts.mjs --checksums --artifacts <file> --out <file>
  --check-pubkey         plugins.updater.pubkey è una chiave pubblica minisign valida
  --list                 gli artefatti di un sistema, in JSON
  --os <sistema>         con --list: macos, linux oppure windows
  --version <v>          la versione del rilascio
  --root <cartella>      con --list: la cartella bundle dei prodotti della CLI
  --target <triple>      con --list, su macOS: il target di Tauri
  --verify               le firme verificano con la chiave pubblica
  --artifacts <file>     l'elenco di --list
  --config <file>        il tauri.conf.json con la chiave pubblica (default: quello dell'applicazione)
  --checksums            le somme SHA-256, nel formato di sha256sum
  --out <file>           con --checksums: dove scriverle`;

const MODES = Object.freeze({
  "--check-pubkey": { name: "checkPubkey", allows: ["--config"] },
  "--list": { name: "list", allows: ["--os", "--version", "--root", "--target"] },
  "--verify": { name: "verify", allows: ["--artifacts", "--version", "--config"] },
  "--checksums": { name: "checksums", allows: ["--artifacts", "--out"] },
});

const OPTIONS = Object.freeze({
  ...Object.fromEntries(
    Object.entries(MODES).map(([flag, mode]) => [flag, { name: mode.name }]),
  ),
  "--os": { name: "os", value: true },
  "--version": { name: "version", value: true },
  "--root": { name: "root", value: true },
  "--target": { name: "target", value: true },
  "--artifacts": { name: "artifacts", value: true },
  "--config": { name: "config", value: true },
  "--out": { name: "out", value: true },
});

// Le opzioni che un modo non ammette: il modo sbagliato si ferma con l'uso,
// non con una lettura a metà.
function unexpectedOptions(mode, options) {
  const names = new Set([...MODES[mode].allows, mode].map((flag) => OPTIONS[flag].name));
  return Object.keys(OPTIONS).filter(
    (flag) => !names.has(OPTIONS[flag].name) && options[OPTIONS[flag].name] !== undefined,
  );
}

function noRest(options) {
  if (options.rest.length > 0) {
    throw new Failure(`argomenti non compresi: ${options.rest.join(" ")}`, 2);
  }
}

// L'elenco degli artefatti scritto da `--list`.
function readArtifacts(file) {
  let list;
  try {
    list = JSON.parse(readFileSync(file, "utf8"));
  } catch (error) {
    throw new Failure(`l'elenco degli artefatti non si legge come JSON: ${file} (${error.message})`);
  }
  if (
    !Array.isArray(list) ||
    list.length === 0 ||
    list.some(
      (each) =>
        typeof each?.path !== "string" ||
        typeof each?.name !== "string" ||
        typeof each?.updater !== "boolean" ||
        (each.signature !== null &&
          (typeof each.signature?.path !== "string" || typeof each.signature?.name !== "string")),
    )
  ) {
    throw new Failure(`l'elenco degli artefatti non è quello di --list: ${file}`, 2);
  }
  return list;
}

// Gli artefatti che mancano fermano con tutti i loro nomi.
function requirePresent(artifacts) {
  const missing = missingArtifacts(artifacts);
  if (missing.length > 0) throw new Failure(missing.join("\n"));
}

function main(argv, usage) {
  const options = parseArguments(argv, OPTIONS, { bare: true });
  if (options.help) {
    showUsage(usage);
    return;
  }
  const modes = Object.keys(MODES).filter((flag) => options[MODES[flag].name] === true);
  if (modes.length !== 1) {
    throw new Failure(
      `serve uno, e uno solo, fra ${Object.keys(MODES).join(", ")}; dati: ${modes.join(", ") || "nessuno"}`,
      2,
    );
  }
  const [mode] = modes;
  const unexpected = unexpectedOptions(mode, options);
  if (unexpected.length > 0) throw new Failure(`con ${mode} non si danno: ${unexpected.join(" ")}`, 2);
  if (mode === "--check-pubkey") {
    noRest(options);
    const key = updaterPublicKey(options.config);
    const identifier = key.keyId.toString("hex");
    console.log(`La chiave pubblica dell'updater è una chiave Ed25519 di minisign (identificatore ${identifier}).`);
    return;
  }
  if (mode === "--list") {
    noRest(options);
    if (options.os === undefined || options.version === undefined || options.root === undefined) {
      throw new Failure("con --list servono --os, --version e --root", 2);
    }
    if (options.os === "macos" && options.target === undefined) {
      throw new Failure("su macOS serve --target, il target di Tauri", 2);
    }
    const artifacts = releaseArtifacts({
      os: options.os,
      version: options.version,
      root: options.root,
      target: options.target ?? null,
    });
    process.stdout.write(`${JSON.stringify(artifacts, null, 2)}\n`);
    return;
  }
  if (mode === "--verify") {
    if (options.artifacts !== undefined && options.rest.length > 0) {
      throw new Failure("--verify prende --artifacts oppure dei file, non entrambi", 2);
    }
    const artifacts =
      options.artifacts === undefined ? artifactsOfFiles(options.rest) : readArtifacts(options.artifacts);
    if (artifacts.length === 0) throw new Failure("--verify non ha artefatti da verificare", 2);
    requirePresent(artifacts);
    const problems = verifyArtifacts(artifacts, {
      publicKey: updaterPublicKey(options.config),
      version: options.version ?? null,
    });
    if (problems.length > 0) throw new Failure(problems.join("\n"));
    const verified = artifacts.filter((each) => each.updater).length;
    console.log(`Le ${verified} firme verificano con la chiave pubblica dell'updater.`);
    return;
  }
  noRest(options);
  if (options.artifacts === undefined || options.out === undefined) {
    throw new Failure("con --checksums servono --artifacts e --out", 2);
  }
  const artifacts = readArtifacts(options.artifacts);
  requirePresent(artifacts);
  const text = checksumsText(artifacts);
  writeFileSync(options.out, text);
  process.stdout.write(text);
}

runScript("release-artifacts", USAGE, main);
