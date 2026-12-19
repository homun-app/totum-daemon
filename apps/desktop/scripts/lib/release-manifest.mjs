// I manifest dei canali dell'updater (DA7b), puri: dal tag il canale, dalle
// release pubblicate le più recenti dei due canali, dai file firmati di una
// release il suo manifest. Due file con due indirizzi fissi sul ramo orfano
// `update-manifests`: `stable.json` descrive la release pubblicata più recente
// senza pre-rilascio, `beta.json` la più recente in assoluto, così chi sta su
// una Beta riceve anche la Stable che la supera e chi sta su Stable non
// riceve mai una Beta. L'ordine di pubblicazione non conta: i canali si
// ricalcolano ogni volta sull'elenco delle release pubblicate. La riga di
// comando è `release-manifest.mjs`.
//
// Le chiavi di `platforms` nominano anche il formato, come le cerca il plugin
// dell'updater (`{os}-{arch}-{tipo del pacchetto}`), così un'installazione da
// `.deb` non riceve mai l'AppImage. Se una delle cinque manca, o una firma non
// ha il suo file nella stessa release, non si scrive nulla: meglio un canale
// fermo che un aggiornamento rotto.

import { readFileSync } from "node:fs";
import { join } from "node:path";

import { Failure } from "./cli.mjs";
import { parseSignature } from "./minisign.mjs";
import { PRODUCT_NAME } from "./package-check.mjs";
import { compareVersions } from "./release-notes.mjs";
import { SEMVER } from "./versions.mjs";

export const REPOSITORY = "homun-app/totum-daemon";
export const DOWNLOAD_BASE = `https://github.com/${REPOSITORY}/releases/download`;
export const MANIFEST_BRANCH = "update-manifests";

export const CHANNELS = Object.freeze(["stable", "beta"]);
export const CHANNEL_FILES = Object.freeze({ stable: "stable.json", beta: "beta.json" });
export const MANIFEST_ADDRESSES = Object.freeze(
  Object.fromEntries(
    CHANNELS.map((channel) => [
      channel,
      `https://raw.githubusercontent.com/${REPOSITORY}/${MANIFEST_BRANCH}/${CHANNEL_FILES[channel]}`,
    ]),
  ),
);

// Le cinque chiavi di `platforms`, nell'ordine in cui si scrivono.
export const PLATFORM_KEYS = Object.freeze([
  "darwin-aarch64-app",
  "darwin-x86_64-app",
  "windows-x86_64-nsis",
  "linux-x86_64-appimage",
  "linux-x86_64-deb",
]);

// I formati firmati, dal suffisso del nome del file — ciò che segue
// `Totum_<versione>_` — alle chiavi che nomina. L'archivio universale di macOS
// serve a entrambe le architetture; dell'AppImage si accetta il file com'è,
// che è come lo firma `createUpdaterArtifacts: true`, o dentro il suo
// `.tar.gz`, che è come lo firmava il modo compatibile con v1.
const FORMATS = Object.freeze([
  Object.freeze({
    suffix: "universal.app.tar.gz",
    keys: Object.freeze(["darwin-aarch64-app", "darwin-x86_64-app"]),
  }),
  Object.freeze({ suffix: "x64-setup.exe", keys: Object.freeze(["windows-x86_64-nsis"]) }),
  Object.freeze({ suffix: "amd64.deb", keys: Object.freeze(["linux-x86_64-deb"]) }),
  Object.freeze({ suffix: "amd64.AppImage", keys: Object.freeze(["linux-x86_64-appimage"]) }),
  Object.freeze({ suffix: "amd64.AppImage.tar.gz", keys: Object.freeze(["linux-x86_64-appimage"]) }),
]);

// Il pre-rilascio che fa di una versione una Beta.
const BETA_PRERELEASE = /^(?:beta|rc)\.[1-9]\d*$/;

// Una data e un'ora RFC 3339, com'è `published_at` dell'API di GitHub e come
// le legge il plugin.
const RFC3339 = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})$/;

// Il rilascio di un tag: `v` e una versione semantica, senza metadati di build
// — due tag che differiscono per `+…` sono la stessa versione, e la scelta del
// canale non saprebbe quale dei due preferire —; con il pre-rilascio `beta.N`
// oppure `rc.N` è del canale Beta, senza pre-rilascio di Stable. Con
// qualunque altro pre-rilascio — `-alpha.1`, `-dev` — non è un rilascio di un
// canale: `null`, come per un tag che non è `v` e una versione.
export function releaseOfTag(tag) {
  if (typeof tag !== "string" || !tag.startsWith("v")) return null;
  const version = tag.slice(1);
  if (!SEMVER.test(version)) return null;
  const match = SEMVER.exec(version);
  // Il quinto gruppo del pattern sono i metadati di build.
  if (match[5] !== undefined) return null;
  const prerelease = match[4];
  if (prerelease === undefined) return { version, channel: "stable" };
  return BETA_PRERELEASE.test(prerelease) ? { version, channel: "beta" } : null;
}

// Le chiavi di piattaforma di un file di una release, dalla sua versione:
// `null` se non è un artefatto firmato dell'updater.
export function platformKeysOf(name, version) {
  const start = `${PRODUCT_NAME}_${version}_`;
  if (typeof name !== "string" || !name.startsWith(start)) return null;
  const suffix = name.slice(start.length);
  const format = FORMATS.find((each) => each.suffix === suffix);
  return format === undefined ? null : [...format.keys];
}

// Gli artefatti dell'updater di una release, uno per chiave di piattaforma, e
// i problemi che lo impediscono: una firma senza il suo file, due file per la
// stessa chiave, una piattaforma senza file, un file senza la sua firma.
export function updaterAssets(assets, version) {
  const problems = [];
  const names = new Set(assets.map((asset) => asset.name));
  const found = new Map();
  for (const { name } of assets) {
    if (name.endsWith(".sig") && !names.has(name.slice(0, -".sig".length))) {
      problems.push(`${name} è una firma senza il suo file nella stessa release`);
    }
  }
  for (const { name, url } of assets) {
    const keys = platformKeysOf(name, version);
    if (keys === null) continue;
    for (const key of keys) {
      const previous = found.get(key);
      if (previous !== undefined) {
        problems.push(`due file per ${key}: ${previous.name} e ${name}`);
      } else {
        found.set(key, { key, name, url, signature: `${name}.sig` });
      }
    }
  }
  for (const key of PLATFORM_KEYS) {
    if (!found.has(key)) problems.push(`manca ${key}: nessun file firmato per questa piattaforma e formato`);
  }
  for (const asset of found.values()) {
    if (!names.has(asset.signature)) problems.push(`${asset.name} non ha la sua firma ${asset.signature}`);
  }
  return { assets: PLATFORM_KEYS.flatMap((key) => (found.has(key) ? [found.get(key)] : [])), problems };
}

// Il manifest di una release: versione, data di pubblicazione e, per ogni
// piattaforma, la firma — il contenuto del file `.sig` — e l'indirizzo pubblico
// del file. `signatures` va letta dai file `.sig` della release, per nome.
// Un problema — una piattaforma che manca, una firma che non si legge o che
// non è una firma, due chiave, un indirizzo che non è quello atteso — è un
// `Failure` che li dice tutti.
export function channelManifest(release, signatures) {
  const tag = releaseOfTag(release.tag);
  if (tag === null) {
    throw new Failure(
      `"${release.tag}" non è un tag di rilascio: v e una versione semantica, Beta o Stable`,
    );
  }
  const { assets, problems: found } = updaterAssets(release.assets ?? [], tag.version);
  const problems = [...found];
  const platforms = {};
  let keyId = null;
  // L'archivio universale di macOS serve a due chiavi: ogni file si controlla una volta.
  const unique = [...new Map(assets.map((asset) => [asset.name, asset])).values()];
  for (const asset of unique) {
    const signature = signatures[asset.signature];
    if (typeof signature !== "string" || signature.trim() === "") {
      problems.push(`manca la firma ${asset.signature}: non è stata letta`);
      continue;
    }
    const text = signature.trim();
    let parsed;
    try {
      parsed = parseSignature(text);
    } catch (error) {
      if (!(error instanceof Failure)) throw error;
      problems.push(`${asset.signature}: ${error.message}`);
      continue;
    }
    // Le firme di una release sono di una chiave sola: quella con cui è stata
    // costruita.
    if (keyId === null) keyId = parsed.keyId;
    else if (!keyId.equals(parsed.keyId)) {
      problems.push(`${asset.signature} è firmata con una chiave diversa dalle altre`);
    }
    const url = `${DOWNLOAD_BASE}/${release.tag}/${asset.name}`;
    if (asset.url !== undefined && asset.url !== url) {
      problems.push(`l'indirizzo di ${asset.name} non è quello atteso: ${url}`);
    }
    for (const { key, name } of assets.filter((each) => each.name === asset.name)) {
      platforms[key] = { signature: text, url: `${DOWNLOAD_BASE}/${release.tag}/${name}` };
    }
  }
  if (typeof release.publishedAt !== "string" || !RFC3339.test(release.publishedAt)) {
    problems.push(
      `la data di pubblicazione di ${release.tag} non è una data RFC 3339: ${release.publishedAt}`,
    );
  }
  if (problems.length > 0) throw new Failure(problems.join("\n"));
  return { version: tag.version, notes: "", pub_date: release.publishedAt, platforms };
}

// Il manifest di un canale senza release: valido per il plugin — nessuna
// versione lo segue — e uguale a quello con cui nasce il ramo.
export function emptyManifest() {
  return { version: "0.0.0", notes: "", platforms: {} };
}

// Un manifest com'è nel ramo: JSON con due spazi e la riga finale.
export function manifestText(manifest) {
  return `${JSON.stringify(manifest, null, 2)}\n`;
}

// Le release pubblicate, nell'ordine in cui arrivano: quelle che non sono
// bozze. Una release che non è un tag di rilascio resta: la salta la scelta dei
// canali, e la si vede nel conteggio.
export function publishedReleases(releases) {
  return releases.filter((release) => release?.draft !== true);
}

// Le release dei due canali fra quelle pubblicate, la più recente per
// versione semantica: Stable fra quelle del canale Stable, Beta fra tutte.
// Senza nessuna, `null` e il canale resta vuoto.
export function channelsOf(releases) {
  const candidates = publishedReleases(releases).flatMap((release) => {
    const tag = releaseOfTag(release?.tag);
    return tag === null ? [] : [{ release, ...tag }];
  });
  const newest = (list) =>
    list.reduce(
      (best, each) => best === null || compareVersions(each.version, best.version) > 0 ? each : best,
      null,
    );
  const stable = newest(candidates.filter((each) => each.channel === "stable"));
  const beta = newest(candidates);
  return { stable: stable?.release ?? null, beta: beta?.release ?? null };
}

// Le firme di una release, lette da `<cartella>/<nome>`: per nome, il testo
// del file; e i problemi di quelle che non si leggono o sono vuote.
export function readSignatures(release, directory) {
  const signatures = {};
  const problems = [];
  for (const { name } of release.assets ?? []) {
    if (!name.endsWith(".sig")) continue;
    const file = join(directory, name);
    try {
      const text = readFileSync(file, "utf8").trim();
      if (text === "") problems.push(`la firma ${name} è vuota: ${file}`);
      else signatures[name] = text;
    } catch (error) {
      problems.push(`la firma ${name} non si legge: ${file} (${error.message})`);
    }
  }
  return { signatures, problems };
}

// I due manifest dalle release: per ogni canale la release scelta e il suo
// manifest, con le firme lette da `<signatures>/<tag>/`, oppure quello vuoto.
// `tag`, se dato, è la release che si sta annunciando — quella di
// `workflow_dispatch` — e deve essere pubblicata. I problemi non fermano la
// lettura: un run dice tutto ciò che non va, di entrambi i canali.
export function channelManifests({ releases, signatures, tag = null }) {
  const problems = [];
  const published = publishedReleases(releases);
  if (tag !== null && !published.some((release) => release?.tag === tag)) {
    problems.push(`"${tag}" non è una release pubblicata di questo repository`);
  }
  const chosen = channelsOf(published);
  const manifests = {};
  for (const channel of CHANNELS) {
    const release = chosen[channel];
    if (release === null) {
      manifests[channel] = emptyManifest();
      continue;
    }
    const read = readSignatures(release, join(signatures, release.tag));
    problems.push(...read.problems.map((problem) => `${release.tag}: ${problem}`));
    try {
      manifests[channel] = channelManifest(release, read.signatures);
    } catch (error) {
      if (!(error instanceof Failure)) throw error;
      problems.push(...error.message.split("\n").map((problem) => `${release.tag}: ${problem}`));
      manifests[channel] = emptyManifest();
    }
  }
  return { manifests, chosen, problems };
}

// Le release nell'elenco dell'API di GitHub (`repos/<proprietario>/<repository>/releases`),
// nella forma di questo modulo: `tag`, `publishedAt`, `draft`, `prerelease` e
// `assets` con `name` e `url`. Un elenco che non lo è è un `Failure`.
export function releasesFromApi(document) {
  if (!Array.isArray(document)) throw new Failure("l'elenco delle release non è una lista");
  return document.map((release) => {
    if (release === null || typeof release !== "object") {
      throw new Failure("una release nell'elenco non è un oggetto");
    }
    return {
      tag: release.tag_name,
      publishedAt: release.published_at ?? null,
      draft: release.draft === true,
      prerelease: release.prerelease === true,
      assets: (Array.isArray(release.assets) ? release.assets : []).map((asset) => ({
        name: asset?.name,
        url: asset?.browser_download_url ?? undefined,
      })),
    };
  });
}
