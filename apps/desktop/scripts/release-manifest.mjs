#!/usr/bin/env node
// I manifest dei canali dell'updater (DA7b): il canale di un tag, i due
// manifest vuoti con cui nasce il ramo `update-manifests` e, dopo la
// pubblicazione di una release, i due manifest delle release pubblicate. La
// riga di comando:
//
//   node scripts/release-manifest.mjs --channel v1.2.3-beta.1      # stampa stable oppure beta
//   node scripts/release-manifest.mjs --empty --out <cartella>     # i due manifest vuoti
//   node scripts/release-manifest.mjs --releases <file> --signatures <cartella> --out <cartella> [--tag <tag>]
//
// `--releases` legge l'elenco dell'API di GitHub
// (`repos/<proprietario>/<repository>/releases`), `--signatures` le cartelle
// `<tag>/` con i file `.sig` delle release, scaricati dal workflow, e `--out`
// riceve `stable.json` e `beta.json`; con `--tag`, la release che si sta
// annunciando, che deve essere pubblicata. Uscita 0 con i manifest scritti, 1
// se un canale non si può scrivere — e allora non se ne scrive nessuno —, 2
// per uso scorretto. Le regole sono pure, in `lib/release-manifest.mjs`, e
// provate da `release-manifest.test.mjs`.

import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

import { Failure, parseArguments, runScript, showUsage } from "./lib/cli.mjs";
import {
  CHANNEL_FILES,
  CHANNELS,
  channelManifests,
  emptyManifest,
  manifestText,
  releaseOfTag,
  releasesFromApi,
} from "./lib/release-manifest.mjs";

const USAGE = `Uso: node scripts/release-manifest.mjs --channel <tag>
       node scripts/release-manifest.mjs --empty --out <cartella>
       node scripts/release-manifest.mjs --releases <file> --signatures <cartella> --out <cartella> [--tag <tag>]
  --channel <tag>       stampa il canale del tag: stable oppure beta
  --empty               con --out: i due manifest vuoti, con cui nasce il ramo update-manifests
  --releases <file>     l'elenco delle release dell'API di GitHub
  --signatures <cartella>  le cartelle <tag>/ con i file .sig delle release
  --tag <tag>           la release che si sta annunciando, che deve essere pubblicata
  --out <cartella>      dove scrivere stable.json e beta.json`;

const OPTIONS = {
  "--channel": { name: "channel", value: true },
  "--empty": { name: "empty" },
  "--out": { name: "out", value: true },
  "--releases": { name: "releases", value: true },
  "--signatures": { name: "signatures", value: true },
  "--tag": { name: "tag", value: true },
};

// Scrive i due manifest nella cartella e lo dice.
function writeManifests(manifests, out) {
  mkdirSync(out, { recursive: true });
  for (const channel of CHANNELS) {
    const file = join(out, CHANNEL_FILES[channel]);
    writeFileSync(file, manifestText(manifests[channel]));
    const { version, platforms } = manifests[channel];
    console.log(
      version === emptyManifest().version
        ? `${CHANNEL_FILES[channel]}: vuoto, nessuna release pubblicata per questo canale (${file})`
        : `${CHANNEL_FILES[channel]}: ${version}, ${Object.keys(platforms).length} piattaforme (${file})`,
    );
  }
}

// L'elenco delle release, letto e nella forma del modulo.
function readReleases(file) {
  let document;
  try {
    document = JSON.parse(readFileSync(file, "utf8"));
  } catch (error) {
    throw new Failure(`l'elenco delle release non si legge come JSON: ${file} (${error.message})`);
  }
  return releasesFromApi(document);
}

function main(argv, usage) {
  const options = parseArguments(argv, OPTIONS);
  if (options.help) {
    showUsage(usage);
    return;
  }
  if (options.rest.length > 0) {
    throw new Failure(`argomenti non compresi: ${options.rest.join(" ")}`, 2);
  }
  if (options.channel !== undefined) {
    const others = Object.keys(OPTIONS).filter(
      (flag) => flag !== "--channel" && options[OPTIONS[flag].name] !== undefined,
    );
    if (others.length > 0) throw new Failure(`--channel va da solo, non con ${others.join(" ")}`, 2);
    const release = releaseOfTag(options.channel);
    if (release === null) {
      throw new Failure(
        `"${options.channel}" non è un tag di rilascio: v e una versione semantica, ` +
          "con il pre-rilascio beta.N oppure rc.N per la Beta",
      );
    }
    console.log(release.channel);
    return;
  }
  if (options.out === undefined) throw new Failure("serve --out <cartella>", 2);
  if (options.empty === true) {
    if (options.releases !== undefined || options.signatures !== undefined || options.tag !== undefined) {
      throw new Failure("--empty va da solo, con --out", 2);
    }
    writeManifests({ stable: emptyManifest(), beta: emptyManifest() }, options.out);
    return;
  }
  if (options.releases === undefined || options.signatures === undefined) {
    throw new Failure("servono --releases <file> e --signatures <cartella>, oppure --empty", 2);
  }
  const { manifests, problems } = channelManifests({
    releases: readReleases(options.releases),
    signatures: options.signatures,
    tag: options.tag ?? null,
  });
  for (const problem of problems) console.error(`release-manifest: ${problem}`);
  if (problems.length > 0) throw new Failure("i canali restano com'erano: nessun manifest scritto");
  writeManifests(manifests, options.out);
}

runScript("release-manifest", USAGE, main);
