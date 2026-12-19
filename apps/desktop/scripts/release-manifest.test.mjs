// Prove della parte pura di `release-manifest.mjs` (DA7b): il canale di un
// tag, le chiavi di piattaforma dai nomi dei file firmati, il manifest di una
// release e ciò che lo impedisce, la scelta dei canali fra le release
// pubblicate, i due manifest con le firme lette dalla cartella, l'elenco
// dell'API di GitHub e la riga di comando. Le firme sono una firma vera, fatta
// con la CLI di Tauri e una coppia di prova di cui la chiave privata è stata
// buttata (`release-artifacts.test.mjs`), e quella di prova del plugin.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

import { Failure } from "./lib/cli.mjs";
import {
  CHANNEL_FILES,
  CHANNELS,
  DOWNLOAD_BASE,
  MANIFEST_ADDRESSES,
  PLATFORM_KEYS,
  channelManifest,
  channelManifests,
  channelsOf,
  emptyManifest,
  manifestText,
  platformKeysOf,
  publishedReleases,
  readSignatures,
  releaseOfTag,
  releasesFromApi,
  updaterAssets,
} from "./lib/release-manifest.mjs";
import { appDir, tauriDir } from "./lib/workspace.mjs";

const SIGNATURE =
  "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVSZmpmNElDc1dpUVVWclFGRG95T2tJVlMxa1hmMHJCTDNhRWdnckdRcTVRcWF4MndnMHhXTjAvVCtqVld0dmpwRkU2c2Jzdy9SaFBybGVmKzNST2c2Snk4d1J5L3psVVFNPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk3NjQ0MzEyCWZpbGU6cGF5bG9hZC50eHQJdmVyc2lvbjoxLjIuMwowUE11QmRDaG1NUUVQeXhaRTc1SnQyTW9TNW4vczJFSFBiVzJ0RmRKVkJDekVpd2E2NVljUWhoVk9wb0djWUtoMVM5Q21Bb1Q0VmJUTUEvUm1jaDlBQT09Cg==";
// La firma di prova del plugin, fatta con un'altra chiave.
const OTHER_SIGNATURE = Buffer.from(
  "untrusted comment: signature from tauri secret key\nRUTX5qZvdPSepPF2zsjvP/L/TQtBLRnWRvaq+4omK1UEugtQp/USrGiI1v762sDy3id3aor7bRC9ETyeot6lMHHrWoZ5hjUM1Qc=\ntrusted comment: timestamp:1791649051\tfile:payload\tversion:2.0.0\nDDq2CLOEl5cQmC2eJRHlnZPVViOZsu1CjpPKQoei4A/XBfkDqGO0B+QMrcrHgEQ5qV3mne75tdFWhJpqUXh9AA==",
  "utf8",
).toString("base64");

const download = (tag, name) => `${DOWNLOAD_BASE}/${tag}/${name}`;

// I file di una release: il DMG, che non è dell'updater, e i cinque artefatti
// con le loro firme. `appimage` è il file com'è o dentro il suo `.tar.gz`.
function files(tag, { appimage = "Totum_{v}_amd64.AppImage" } = {}) {
  const version = tag.slice(1);
  const updater = [
    `Totum_${version}_universal.app.tar.gz`,
    `Totum_${version}_x64-setup.exe`,
    `Totum_${version}_amd64.deb`,
    appimage.replace("{v}", version),
  ];
  return [`Totum_${version}_universal.dmg`, ...updater.flatMap((name) => [name, `${name}.sig`])];
}

// Una release nella forma del modulo: gli asset con gli indirizzi attesi.
function release(tag, { names = files(tag), publishedAt = "2026-12-19T10:00:00Z", draft = false } = {}) {
  return {
    tag,
    publishedAt,
    draft,
    prerelease: releaseOfTag(tag)?.channel === "beta",
    assets: names.map((name) => ({ name, url: download(tag, name) })),
  };
}

// Le firme di una release, dal suo elenco di file: tutte la stessa, che è di
// una chiave sola.
const signaturesOf = (names) =>
  Object.fromEntries(names.filter((name) => name.endsWith(".sig")).map((name) => [name, SIGNATURE]));

// Il manifest atteso di una release completa.
function expectedManifest(tag, { appimage = "Totum_{v}_amd64.AppImage" } = {}) {
  const version = tag.slice(1);
  const entry = (name) => ({ signature: SIGNATURE, url: download(tag, name.replace("{v}", version)) });
  return {
    version,
    notes: "",
    pub_date: "2026-12-19T10:00:00Z",
    platforms: {
      "darwin-aarch64-app": entry(`Totum_{v}_universal.app.tar.gz`),
      "darwin-x86_64-app": entry(`Totum_{v}_universal.app.tar.gz`),
      "windows-x86_64-nsis": entry(`Totum_{v}_x64-setup.exe`),
      "linux-x86_64-appimage": entry(appimage),
      "linux-x86_64-deb": entry(`Totum_{v}_amd64.deb`),
    },
  };
}

const problemsOf = (call) => {
  try {
    call();
  } catch (error) {
    if (!(error instanceof Failure)) throw error;
    return error.message.split("\n");
  }
  return [];
};

// Una cartella di prova con le firme delle release scaricate, `<tag>/<nome>.sig`.
function downloaded(t, releases, { missing = [], empty = [] } = {}) {
  const directory = mkdtempSync(join(tmpdir(), "totum-release-manifest-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  for (const each of releases) {
    mkdirSync(join(directory, each.tag), { recursive: true });
    for (const name of files(each.tag).filter((file) => file.endsWith(".sig"))) {
      if (missing.includes(name)) continue;
      writeFileSync(join(directory, each.tag, name), empty.includes(name) ? "\n" : SIGNATURE);
    }
  }
  return directory;
}

// Esegue lo script con Node e ne restituisce uscita, standard output ed error.
function run(...args) {
  const result = spawnSync(process.execPath, [join(appDir, "scripts", "release-manifest.mjs"), ...args], {
    encoding: "utf8",
  });
  return { code: result.status, stdout: result.stdout, stderr: result.stderr };
}

// L'elenco nell'API di GitHub, com'è `releases.json` del workflow.
const api = (releases) =>
  releases.map((each) => ({
    tag_name: each.tag,
    published_at: each.publishedAt,
    draft: each.draft,
    prerelease: each.prerelease,
    assets: each.assets.map((asset) => ({ name: asset.name, size: 1234, browser_download_url: asset.url })),
  }));

test("il canale di un tag: Stable senza pre-rilascio, Beta con beta.N oppure rc.N, nessuno per il resto", () => {
  assert.deepEqual(releaseOfTag("v1.2.3"), { version: "1.2.3", channel: "stable" });
  assert.deepEqual(releaseOfTag("v0.1.0"), { version: "0.1.0", channel: "stable" });
  assert.deepEqual(releaseOfTag("v0.1.0-beta.1"), { version: "0.1.0-beta.1", channel: "beta" });
  assert.deepEqual(releaseOfTag("v1.0.0-rc.3"), { version: "1.0.0-rc.3", channel: "beta" });
  for (const tag of [
    "v1.0.0+build.5",
    "v1.0.0-rc.1+build.5",
    "v1.0.0-alpha.1",
    "v1.0.0-beta",
    "v1.0.0-beta.0",
    "v1.0.0-beta.01",
    "v1.0.0-beta.1.2",
    "v1.0.0-rc",
    "v1.0.0-dev",
    "v1.0",
    "v01.0.0",
    "1.0.0",
    "release-1.0.0",
    "v",
    "",
    undefined,
    null,
  ]) {
    assert.equal(releaseOfTag(tag), null, tag);
  }
});

test("le chiavi di piattaforma, dal suffisso del nome e con la versione che deve portare", () => {
  assert.deepEqual(platformKeysOf("Totum_1.2.3_universal.app.tar.gz", "1.2.3"), [
    "darwin-aarch64-app",
    "darwin-x86_64-app",
  ]);
  assert.deepEqual(platformKeysOf("Totum_1.2.3_x64-setup.exe", "1.2.3"), ["windows-x86_64-nsis"]);
  assert.deepEqual(platformKeysOf("Totum_1.2.3_amd64.deb", "1.2.3"), ["linux-x86_64-deb"]);
  assert.deepEqual(platformKeysOf("Totum_1.2.3_amd64.AppImage", "1.2.3"), ["linux-x86_64-appimage"]);
  assert.deepEqual(platformKeysOf("Totum_1.2.3_amd64.AppImage.tar.gz", "1.2.3"), ["linux-x86_64-appimage"]);
  assert.deepEqual(
    platformKeysOf("Totum_0.1.0-beta.1_amd64.deb", "0.1.0-beta.1"),
    ["linux-x86_64-deb"],
  );
  // Un'altra versione nel nome, un altro prodotto, il DMG, una firma, un
  // formato sconosciuto.
  for (const [name, version] of [
    ["Totum_1.2.4_amd64.deb", "1.2.3"],
    ["Other_1.2.3_amd64.deb", "1.2.3"],
    ["Totum_1.2.3_universal.dmg", "1.2.3"],
    ["Totum_1.2.3_amd64.deb.sig", "1.2.3"],
    ["Totum_1.2.3_amd64.rpm", "1.2.3"],
    ["Totum_1.2.3_amd64.AppImage.zip", "1.2.3"],
    ["Totum_1.2.3_x64-setup.exe.sig", "1.2.3"],
    ["", "1.2.3"],
    [undefined, "1.2.3"],
  ]) {
    assert.equal(platformKeysOf(name, version), null, name);
  }
  assert.deepEqual(PLATFORM_KEYS, [
    "darwin-aarch64-app",
    "darwin-x86_64-app",
    "windows-x86_64-nsis",
    "linux-x86_64-appimage",
    "linux-x86_64-deb",
  ]);
});

test("il manifest di una release completa: cinque piattaforme, le firme e gli indirizzi della release", () => {
  const stable = release("v1.2.3");
  const manifest = channelManifest(stable, signaturesOf(files("v1.2.3")));
  assert.deepEqual(manifest, expectedManifest("v1.2.3"));
  assert.deepEqual(Object.keys(manifest.platforms), [...PLATFORM_KEYS]);
  assert.deepEqual(Object.keys(manifest), ["version", "notes", "pub_date", "platforms"]);
  assert.equal(
    manifestText(manifest),
    `${JSON.stringify(expectedManifest("v1.2.3"), null, 2)}\n`,
  );
  // La stessa cosa per una Beta, e con l'AppImage dentro il suo archivio.
  const beta = release("v1.2.3-beta.1", { names: files("v1.2.3-beta.1", { appimage: "Totum_{v}_amd64.AppImage.tar.gz" }) });
  assert.deepEqual(
    channelManifest(beta, signaturesOf(beta.assets.map((each) => each.name))),
    expectedManifest("v1.2.3-beta.1", { appimage: "Totum_{v}_amd64.AppImage.tar.gz" }),
  );
  // Le firme con degli spazi attorno entrano pulite nel manifest.
  const padded = Object.fromEntries(
    Object.entries(signaturesOf(files("v1.2.3"))).map(([name, text]) => [name, ` ${text}\n`]),
  );
  assert.deepEqual(channelManifest(stable, padded), expectedManifest("v1.2.3"));
});

test("una piattaforma che manca, una firma senza file, un file senza firma, due file per una chiave", () => {
  const complete = files("v1.2.3").map((name) => ({ name, url: download("v1.2.3", name) }));
  assert.deepEqual(updaterAssets(complete, "1.2.3").problems, []);
  // Manca il `.deb`.
  const noDeb = complete.filter((each) => !each.name.includes("_amd64.deb"));
  assert.deepEqual(updaterAssets(noDeb, "1.2.3").problems, [
    "manca linux-x86_64-deb: nessun file firmato per questa piattaforma e formato",
  ]);
  // Manca la firma dell'installer, e c'è la firma di un file che non c'è.
  const broken = complete.filter((each) => each.name !== "Totum_1.2.3_x64-setup.exe.sig");
  broken.push({ name: "Totum_1.2.3_universal.dmg.sig", url: download("v1.2.3", "Totum_1.2.3_universal.dmg.sig") });
  broken.push({ name: "Totum_1.2.4_amd64.deb.sig", url: download("v1.2.3", "Totum_1.2.4_amd64.deb.sig") });
  assert.deepEqual(updaterAssets(broken, "1.2.3").problems, [
    "Totum_1.2.4_amd64.deb.sig è una firma senza il suo file nella stessa release",
    "Totum_1.2.3_x64-setup.exe non ha la sua firma Totum_1.2.3_x64-setup.exe.sig",
  ]);
  // L'AppImage com'è e dentro l'archivio: due file per lo stesso canale.
  const twice = complete.map((each) => each.name);
  twice.push("Totum_1.2.3_amd64.AppImage.tar.gz", "Totum_1.2.3_amd64.AppImage.tar.gz.sig");
  assert.deepEqual(updaterAssets(twice.map((name) => ({ name })), "1.2.3").problems, [
    "due file per linux-x86_64-appimage: Totum_1.2.3_amd64.AppImage e Totum_1.2.3_amd64.AppImage.tar.gz",
  ]);
  // Senza nulla.
  assert.equal(updaterAssets([], "1.2.3").assets.length, 0);
  assert.equal(updaterAssets([], "1.2.3").problems.length, PLATFORM_KEYS.length);
});

test("una firma che non si è letta, che non è una firma, che è di due chiave; un tag, una data o un indirizzo che non tornano", () => {
  const stable = release("v1.2.3");
  const names = files("v1.2.3");
  // Una firma non letta.
  const unread = signaturesOf(names);
  delete unread["Totum_1.2.3_x64-setup.exe.sig"];
  assert.deepEqual(problemsOf(() => channelManifest(stable, unread)), [
    "manca la firma Totum_1.2.3_x64-setup.exe.sig: non è stata letta",
  ]);
  // Una firma che non è una firma.
  assert.deepEqual(
    problemsOf(() => channelManifest(stable, { ...signaturesOf(names), "Totum_1.2.3_amd64.deb.sig": "non è base64" })),
    ["Totum_1.2.3_amd64.deb.sig: la firma non è base64"],
  );
  // Una firma di un'altra chiave.
  assert.deepEqual(
    problemsOf(() =>
      channelManifest(stable, { ...signaturesOf(names), "Totum_1.2.3_amd64.deb.sig": OTHER_SIGNATURE })),
    ["Totum_1.2.3_amd64.deb.sig è firmata con una chiave diversa dalle altre"],
  );
  // Un tag che non è di un canale.
  assert.deepEqual(problemsOf(() => channelManifest(release("v1.0.0-alpha.1"), signaturesOf(files("v1.0.0-alpha.1")))), [
    '"v1.0.0-alpha.1" non è un tag di rilascio: v e una versione semantica, Beta o Stable',
  ]);
  // La data e gli indirizzi.
  const dated = release("v1.2.3", { publishedAt: "19 dicembre 2026" });
  assert.match(problemsOf(() => channelManifest(dated, signaturesOf(names)))[0], /non è una data RFC 3339: 19 dicembre 2026/);
  const elsewhere = release("v1.2.3");
  elsewhere.assets[1].url = "https://example.invalid/Totum_1.2.3_universal.app.tar.gz";
  assert.deepEqual(problemsOf(() => channelManifest(elsewhere, signaturesOf(names))), [
    `l'indirizzo di Totum_1.2.3_universal.app.tar.gz non è quello atteso: ${download("v1.2.3", "Totum_1.2.3_universal.app.tar.gz")}`,
  ]);
  // Senza la data affatto.
  assert.deepEqual(problemsOf(() => channelManifest({ ...stable, publishedAt: undefined }, signaturesOf(names))), [
    "la data di pubblicazione di v1.2.3 non è una data RFC 3339: undefined",
  ]);
  // I problemi si dicono tutti insieme.
  const all = problemsOf(() => channelManifest(release("v1.2.3", { names: ["Totum_1.2.3_amd64.deb"] }), {}));
  assert.equal(all.length, PLATFORM_KEYS.length - 1 + 1 + 1);
  assert.ok(all.includes("manca la firma Totum_1.2.3_amd64.deb.sig: non è stata letta"));
});

test("i canali da un elenco di release pubblicate in disordine: la più recente per versione", () => {
  const v100 = release("v1.0.0", { publishedAt: "2026-10-01T00:00:00Z" });
  const beta2 = release("v1.1.0-beta.2", { publishedAt: "2026-11-15T00:00:00Z" });
  const beta1 = release("v1.1.0-beta.1", { publishedAt: "2026-11-20T00:00:00Z" });
  const v101 = release("v1.0.1", { publishedAt: "2026-11-01T00:00:00Z" });
  // Pubblicate dopo, ma più vecchie: non contano; una bozza nemmeno.
  const draft = release("v2.0.0", { draft: true });
  const alpha = release("v1.5.0-alpha.1");
  const odd = { ...release("v1.9.9"), tag: "experiment" };
  assert.deepEqual(channelsOf([v100, beta2, beta1, v101, draft, alpha, odd]), { stable: v101, beta: beta2 });
  // Una Stable più recente della Beta: chi sta su Beta la riceve.
  const v110 = release("v1.1.0", { publishedAt: "2026-12-01T00:00:00Z" });
  assert.deepEqual(channelsOf([v110, beta2, beta1, v101]), { stable: v110, beta: v110 });
  // Una Beta più recente della Stable: chi sta su Stable non la riceve.
  const beta3 = release("v1.2.0-beta.1", { publishedAt: "2026-12-10T00:00:00Z" });
  assert.deepEqual(channelsOf([beta3, v110, beta2]), { stable: v110, beta: beta3 });
  // Una release candidate più recente della Stable, e chi sta su Stable resta.
  const rc = release("v2.0.0-rc.1");
  const v19 = release("v1.9.0");
  assert.deepEqual(channelsOf([rc, beta3, v19, v110]), { stable: v19, beta: rc });
  // Solo Beta, o niente.
  assert.deepEqual(channelsOf([beta1, draft]), { stable: null, beta: beta1 });
  assert.deepEqual(channelsOf([]), { stable: null, beta: null });
  assert.deepEqual(channelsOf([draft, alpha]), { stable: null, beta: null });
  assert.deepEqual(publishedReleases([draft, v100]), [v100]);
  assert.deepEqual(publishedReleases([draft]), []);
});

test("i due manifest con le firme lette dalla cartella, e ciò che li fermano", (t) => {
  const stable = release("v1.0.1");
  const beta = release("v1.1.0-beta.2");
  const signatures = downloaded(t, [stable, beta]);
  const built = channelManifests({ releases: [beta, stable], signatures });
  assert.deepEqual(built.problems, []);
  assert.deepEqual(built.chosen, { stable, beta });
  assert.deepEqual(built.manifests, { stable: expectedManifest("v1.0.1"), beta: expectedManifest("v1.1.0-beta.2") });
  // Senza una release per un canale il manifest è vuoto; il tag annunciato
  // dev'essere fra le pubblicate.
  const only = channelManifests({ releases: [beta], signatures, tag: "v1.1.0-beta.2" });
  assert.deepEqual(only.problems, []);
  assert.deepEqual(only.manifests, { stable: emptyManifest(), beta: expectedManifest("v1.1.0-beta.2") });
  assert.deepEqual(channelManifests({ releases: [beta], signatures, tag: "v1.0.1" }).problems, [
    '"v1.0.1" non è una release pubblicata di questo repository',
  ]);
  // Una firma che manca, vuota, o di un'altra chiave: i problemi di entrambi i
  // canali, e il manifest di quel canale resta vuoto.
  const broken = downloaded(t, [stable, beta], {
    missing: ["Totum_1.0.1_amd64.deb.sig"],
    empty: ["Totum_1.1.0-beta.2_x64-setup.exe.sig"],
  });
  writeFileSync(join(broken, "v1.0.1", "Totum_1.0.1_amd64.AppImage.sig"), OTHER_SIGNATURE);
  const halted = channelManifests({ releases: [beta, stable], signatures: broken });
  assert.deepEqual(
    halted.problems.filter((problem) => problem.includes("non si legge") || problem.includes("è vuota")),
    [
      `v1.0.1: la firma Totum_1.0.1_amd64.deb.sig non si legge: ${join(broken, "v1.0.1", "Totum_1.0.1_amd64.deb.sig")} (ENOENT: no such file or directory, open '${join(broken, "v1.0.1", "Totum_1.0.1_amd64.deb.sig")}')`,
      `v1.1.0-beta.2: la firma Totum_1.1.0-beta.2_x64-setup.exe.sig è vuota: ${join(broken, "v1.1.0-beta.2", "Totum_1.1.0-beta.2_x64-setup.exe.sig")}`,
    ],
  );
  assert.ok(halted.problems.includes("v1.0.1: manca la firma Totum_1.0.1_amd64.deb.sig: non è stata letta"));
  assert.ok(
    halted.problems.includes("v1.0.1: Totum_1.0.1_amd64.AppImage.sig è firmata con una chiave diversa dalle altre"),
  );
  assert.ok(halted.problems.includes("v1.1.0-beta.2: manca la firma Totum_1.1.0-beta.2_x64-setup.exe.sig: non è stata letta"));
  assert.deepEqual(halted.manifests, { stable: emptyManifest(), beta: emptyManifest() });
  // Le firme di una release si leggono da sole, con i loro problemi: quattro
  // artefatti firmati per cinque piattaforme.
  assert.equal(Object.keys(readSignatures(stable, join(signatures, "v1.0.1")).signatures).length, 4);
  assert.deepEqual(readSignatures(beta, join(signatures, "v1.0.1")).problems.map((problem) => problem.split(":")[0]), [
    "la firma Totum_1.1.0-beta.2_universal.app.tar.gz.sig non si legge",
    "la firma Totum_1.1.0-beta.2_x64-setup.exe.sig non si legge",
    "la firma Totum_1.1.0-beta.2_amd64.deb.sig non si legge",
    "la firma Totum_1.1.0-beta.2_amd64.AppImage.sig non si legge",
  ]);
  assert.deepEqual(readSignatures({ assets: [] }, join(signatures, "none")), { signatures: {}, problems: [] });
});

test("l'elenco dell'API di GitHub, nella forma del modulo", () => {
  const stable = release("v1.0.1");
  const draft = release("v2.0.0", { draft: true, publishedAt: null });
  const fromApi = releasesFromApi(api([stable, draft]));
  assert.deepEqual(fromApi[0], stable);
  assert.deepEqual(fromApi[1], { ...draft, prerelease: false });
  assert.deepEqual(releasesFromApi([]), []);
  assert.deepEqual(releasesFromApi([{ tag_name: "v1.0.0", assets: null }]), [
    { tag: "v1.0.0", publishedAt: null, draft: false, prerelease: false, assets: [] },
  ]);
  assert.throws(() => releasesFromApi({}), Failure);
  assert.throws(() => releasesFromApi("v1.0.0"), Failure);
  assert.throws(() => releasesFromApi([null]), Failure);
});

test("gli indirizzi fissi, il manifest vuoto e il posto della chiave nel repository", () => {
  assert.deepEqual(MANIFEST_ADDRESSES, {
    stable: "https://raw.githubusercontent.com/homun-app/totum-daemon/update-manifests/stable.json",
    beta: "https://raw.githubusercontent.com/homun-app/totum-daemon/update-manifests/beta.json",
  });
  assert.deepEqual(CHANNELS, ["stable", "beta"]);
  assert.deepEqual(CHANNEL_FILES, { stable: "stable.json", beta: "beta.json" });
  assert.deepEqual(manifestText(emptyManifest()), '{\n  "version": "0.0.0",\n  "notes": "",\n  "platforms": {}\n}\n');
  const base = JSON.parse(readFileSync(join(tauriDir, "tauri.conf.json"), "utf8"));
  assert.equal(typeof base.plugins?.updater?.pubkey, "string");
});

test("la riga di comando: il canale, i manifest vuoti, i manifest dalle release", (t) => {
  const directory = mkdtempSync(join(tmpdir(), "totum-release-manifest-cli-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const stable = release("v1.0.1");
  const beta = release("v1.1.0-beta.2");
  const signatures = downloaded(t, [stable, beta]);
  const releases = join(directory, "releases.json");
  writeFileSync(releases, JSON.stringify(api([beta, stable])));
  // Il canale.
  assert.equal(run("--channel", "v1.2.3").stdout, "stable\n");
  assert.equal(run("--channel", "v1.2.3-rc.1").stdout, "beta\n");
  const alpha = run("--channel", "v1.2.3-alpha.1");
  assert.equal(alpha.code, 1);
  assert.match(alpha.stderr, /non è un tag di rilascio/);
  // I manifest vuoti.
  const empty = join(directory, "empty");
  assert.equal(run("--empty", "--out", empty).code, 0);
  assert.equal(readFileSync(join(empty, "stable.json"), "utf8"), manifestText(emptyManifest()));
  assert.equal(readFileSync(join(empty, "beta.json"), "utf8"), manifestText(emptyManifest()));
  // I manifest dalle release.
  const out = join(directory, "out");
  const built = run("--releases", releases, "--signatures", signatures, "--out", out, "--tag", "v1.1.0-beta.2");
  assert.equal(built.code, 0, built.stderr);
  assert.equal(readFileSync(join(out, "stable.json"), "utf8"), manifestText(expectedManifest("v1.0.1")));
  assert.equal(readFileSync(join(out, "beta.json"), "utf8"), manifestText(expectedManifest("v1.1.0-beta.2")));
  assert.match(built.stdout, /stable\.json: 1\.0\.1, 5 piattaforme/);
  assert.match(built.stdout, /beta\.json: 1\.1\.0-beta\.2, 5 piattaforme/);
  // Un tag che non è una release pubblicata: niente è scritto.
  const halted = join(directory, "halted");
  const unpublished = run(
    "--releases",
    releases,
    "--signatures",
    signatures,
    "--out",
    halted,
    "--tag",
    "v9.9.9",
  );
  assert.equal(unpublished.code, 1);
  assert.match(unpublished.stderr, /release-manifest: "v9\.9\.9" non è una release pubblicata/);
  assert.match(unpublished.stderr, /release-manifest: i canali restano com'erano: nessun manifest scritto/);
  assert.equal(existsSync(halted), false);
  assert.equal(run("--releases", releases, "--signatures", join(directory, "nowhere"), "--out", halted).code, 1);
  // L'uso.
  for (const args of [
    [],
    ["--channel", "v1.2.3", "--out", out],
    ["--empty"],
    ["--empty", "--out", out, "--tag", "v1.0.1"],
    ["--out", out],
    ["--releases", releases, "--out", out],
    ["--releases", join(directory, "missing.json"), "--signatures", signatures, "--out", out],
    ["--releases", releases, "--signatures", signatures, "--out", out, "extra"],
  ]) {
    const result = run(...args);
    assert.ok([1, 2].includes(result.code), args.join(" "));
    assert.match(result.stderr, /^release-manifest: /, args.join(" "));
  }
  assert.equal(run("--releases", join(directory, "missing.json"), "--signatures", signatures, "--out", out).code, 1);
  assert.equal(run("--channel", "v1.2.3", "--out", out).code, 2);
  assert.equal(run("--help").code, 0);
});
