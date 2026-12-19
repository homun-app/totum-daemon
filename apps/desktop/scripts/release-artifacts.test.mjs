// Prove della parte pura di `release-artifacts.mjs` e della verifica minisign
// (DA7b): la chiave pubblica dell'updater e le firme — vere, fatte con la CLI
// di Tauri 2.13.1 con una coppia di prova, di cui la chiave privata è stata
// buttata —, gli artefatti dei tre sistemi con i nomi che hanno nella release,
// le somme di controllo e la riga di comando.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash, generateKeyPairSync, sign as signEd25519 } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

import { Failure } from "./lib/cli.mjs";
import { AGENT_PLIST, AGENT_PLIST_SOURCE } from "./lib/package-check.mjs";
import {
  decodeBase64,
  parsePublicKey,
  parseSignature,
  signedVersion,
  verify,
} from "./lib/minisign.mjs";
import {
  artifactsOfFiles,
  checksumsText,
  missingArtifacts,
  releaseArtifacts,
  sha256Of,
  updaterPublicKey,
  verifyArtifacts,
} from "./lib/release-artifacts.mjs";
import { appDir, releaseConfig, tauriDir } from "./lib/workspace.mjs";

// Una coppia di prova generata con `pnpm tauri signer generate --ci -p "" -w
// <file>` e la firma di `PAYLOAD`, fatta con `pnpm tauri signer sign
// --app-version 1.2.3`: `PUBLIC_KEY` è il contenuto del file `.pub`, cioè
// `plugins.updater.pubkey`, e `SIGNATURE` quello del file `.sig`, cioè la
// firma del manifest. La chiave privata è stata buttata.
const PUBLIC_KEY =
  "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDQxQTJDNTBBMDhGRThENUYKUldSZmpmNElDc1dpUWFaejBoMmNqZXo2c2RsaytnMkxUZjhoS2JFZS9wb3RvZnBQZVRDMlN4VnkK";
const PAYLOAD = Buffer.from("totum updater signature vector\n");
const SIGNATURE =
  "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVSZmpmNElDc1dpUVVWclFGRG95T2tJVlMxa1hmMHJCTDNhRWdnckdRcTVRcWF4MndnMHhXTjAvVCtqVld0dmpwRkU2c2Jzdy9SaFBybGVmKzNST2c2Snk4d1J5L3psVVFNPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk3NjQ0MzEyCWZpbGU6cGF5bG9hZC50eHQJdmVyc2lvbjoxLjIuMwowUE11QmRDaG1NUUVQeXhaRTc1SnQyTW9TNW4vczJFSFBiVzJ0RmRKVkJDekVpd2E2NVljUWhoVk9wb0djWUtoMVM5Q21Bb1Q0VmJUTUEvUm1jaDlBQT09Cg==";

// La coppia e la firma di prova del plugin dell'updater 2.14.1, nelle sue
// prove: il plugin verifica `test` con loro. Sono in testo, non in base64.
const PLUGIN_PUBLIC_KEY =
  "untrusted comment: minisign public key: A49EF4746FA6E6D7\nRWTX5qZvdPSepDGWg2bz8n6ArQnBMwgQK1geVosorcbLzcunD+KJ+cYe";
const PLUGIN_SIGNATURE =
  "untrusted comment: signature from tauri secret key\nRUTX5qZvdPSepPF2zsjvP/L/TQtBLRnWRvaq+4omK1UEugtQp/USrGiI1v762sDy3id3aor7bRC9ETyeot6lMHHrWoZ5hjUM1Qc=\ntrusted comment: timestamp:1791649051\tfile:payload\tversion:2.0.0\nDDq2CLOEl5cQmC2eJRHlnZPVViOZsu1CjpPKQoei4A/XBfkDqGO0B+QMrcrHgEQ5qV3mne75tdFWhJpqUXh9AA==";
const encode = (text) => Buffer.from(text, "utf8").toString("base64");

// Una seconda coppia, fatta qui con la libreria di Node: `publicKey` è il
// testo di `plugins.updater.pubkey` e `signature` fa una firma `Ed`, sul file
// letto per intero, con la versione dichiarata.
function anotherKey() {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const keyId = Buffer.from("0102030405060708", "hex");
  const keyLine = Buffer.concat([
    Buffer.from("Ed"),
    keyId,
    Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url"),
  ]).toString("base64");
  const signature = (data, comment) => {
    const signed = signEd25519(null, data, privateKey);
    const global = signEd25519(null, Buffer.concat([signed, Buffer.from(comment)]), privateKey);
    const text = [
      "untrusted comment: signature from tauri secret key",
      Buffer.concat([Buffer.from("Ed"), keyId, signed]).toString("base64"),
      `trusted comment: ${comment}`,
      global.toString("base64"),
    ].join("\n");
    return Buffer.from(text, "utf8").toString("base64");
  };
  return {
    publicKey: encode(`untrusted comment: minisign public key: prova\n${keyLine}\n`),
    signature,
  };
}

// Una cartella di prova con i file di una versione, come li lascia la CLI.
function bundle(t, { os, version = "1.2.3", signed = true }) {
  const root = mkdtempSync(join(tmpdir(), "totum-release-artifacts-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const artifacts = releaseArtifacts({ os, version, root, target: "universal-apple-darwin" });
  for (const artifact of artifacts) {
    mkdirSync(join(artifact.path, ".."), { recursive: true });
    writeFileSync(artifact.path, PAYLOAD);
    if (artifact.signature !== null && signed) writeFileSync(artifact.signature.path, SIGNATURE);
  }
  return artifacts;
}

const problem = (re, call) =>
  assert.throws(call, (error) => error instanceof Failure && re.test(error.message));

// Esegue lo script con Node e ne restituisce uscita, standard output ed error.
function run(...args) {
  const result = spawnSync(process.execPath, [join(appDir, "scripts", "release-artifacts.mjs"), ...args], {
    encoding: "utf8",
  });
  return { code: result.status, stdout: result.stdout, stderr: result.stderr };
}

test("la chiave pubblica è il file `.pub` della CLI, in base64, e una che non lo è è rifiutata", () => {
  const key = parsePublicKey(PUBLIC_KEY);
  assert.equal(key.algorithm, "Ed");
  assert.equal(key.keyId.toString("hex"), "5f8dfe080ac5a241");
  // Il file `.pub` è due righe, il commento e la chiave, con la riga finale.
  const text = Buffer.from(PUBLIC_KEY, "base64").toString("utf8");
  assert.match(text, /^untrusted comment: minisign public key: [0-9A-F]{16}\n[A-Za-z0-9+/]+={0,2}\n$/);
  // Senza chiave, o con testo che non è la chiave.
  for (const bad of ["", "   ", "non è base64", text, `${PUBLIC_KEY}\n`, `${PUBLIC_KEY}AAAAA`]) {
    problem(/la chiave pubblica dell'updater non è base64/, () => parsePublicKey(bad));
  }
  // Una riga, tre righe, un commento fidato al posto di quello sfidato.
  const lines = text.split("\n");
  for (const bad of [lines[1], `${lines[0]}\n${lines[1]}\nextra`, `trusted comment: x\n${lines[1]}`]) {
    problem(/non è una chiave minisign/, () => parsePublicKey(encode(bad)));
  }
  // Quarantuno byte, oppure l'algoritmo `Bd`.
  const bytes = Buffer.from(lines[1], "base64");
  assert.equal(bytes.length, 42);
  const short = Buffer.concat([Buffer.from("Ed"), bytes.subarray(2, 41)]).toString("base64");
  problem(/non è una chiave Ed25519/, () => parsePublicKey(encode(`${lines[0]}\n${short}`)));
  const legacy = Buffer.concat([Buffer.from("Bd"), bytes.subarray(2)]).toString("base64");
  problem(/non è una chiave Ed25519/, () => parsePublicKey(encode(`${lines[0]}\n${legacy}`)));
  // Un testo che non è UTF-8.
  problem(/non è testo UTF-8/, () => parsePublicKey(Buffer.from([0xff, 0xfe, 0xfd, 0xfc]).toString("base64")));
  assert.deepEqual(decodeBase64("QUJD", "x"), Buffer.from("ABC"));
  problem(/x non è base64/, () => decodeBase64("QUJD=", "x"));
  problem(/x non è base64/, () => decodeBase64("QUJ", "x"));
  problem(/x non è base64/, () => decodeBase64("QUJD_R", "x"));
});

test("una firma è quattro righe in base64 e dichiara la versione per cui è stata fatta", () => {
  const signature = parseSignature(SIGNATURE);
  assert.equal(signature.algorithm, "ED");
  assert.ok(signature.keyId.equals(parsePublicKey(PUBLIC_KEY).keyId));
  assert.equal(signature.signature.length, 64);
  assert.equal(signature.globalSignature.length, 64);
  assert.equal(signedVersion(signature), "1.2.3");
  assert.match(signature.trustedComment, /^timestamp:\d+\tfile:payload\.txt\tversion:1\.2\.3$/);
  // Senza `--app-version` la firma non dichiara una versione.
  const text = Buffer.from(SIGNATURE, "base64").toString("utf8");
  const lines = text.split("\n");
  const encodeText = (value) => Buffer.from(value, "utf8").toString("base64");
  const unversioned = lines.map((line) => line.replace("\tversion:1.2.3", ""));
  assert.equal(signedVersion(parseSignature(encodeText(unversioned.join("\n")))), null);
  // Il testo della firma al posto del file, tre righe, cinque.
  assert.equal(lines.length, 5, "con la riga finale vuota del testo");
  for (const bad of [
    text,
    encodeText(lines.slice(0, 3).join("\n")),
    encodeText([...lines.slice(0, 4), "extra"].join("\n")),
  ]) {
    problem(/la firma/, () => parseSignature(bad));
  }
  // Settantatré byte, un algoritmo sconosciuto, una firma globale corta.
  const bytes = Buffer.from(lines[1], "base64");
  const withLine = (index, value) => encodeText(lines.map((line, at) => (at === index ? value : line)).join("\n"));
  const signed = (head, body) => Buffer.concat([Buffer.from(head), body]).toString("base64");
  problem(/non è una firma Ed25519/, () => parseSignature(withLine(1, signed("ED", bytes.subarray(2, 73)))));
  problem(/non è una firma Ed25519/, () => parseSignature(withLine(1, signed("BD", bytes.subarray(2)))));
  problem(/la firma globale della firma non è di 64 byte/, () =>
    parseSignature(withLine(3, Buffer.alloc(32).toString("base64"))));
});

test("la firma verifica come farà il plugin: la chiave, il commento fidato e il file", () => {
  const publicKey = parsePublicKey(PUBLIC_KEY);
  assert.deepEqual(verify(PAYLOAD, SIGNATURE, publicKey), {
    trustedComment: "timestamp:1797644312\tfile:payload.txt\tversion:1.2.3",
    version: "1.2.3",
  });
  // Anche come testo. Con degli spazi attorno non è più la firma del manifest,
  // che il plugin non leggerebbe.
  assert.equal(verify(PAYLOAD, SIGNATURE, PUBLIC_KEY).version, "1.2.3");
  problem(/la firma non è base64/, () => verify(PAYLOAD, `  ${SIGNATURE}\n`, PUBLIC_KEY));
  // Il file cambiato, con la stessa chiave.
  problem(/non corrisponde a questo file/, () => verify(Buffer.from(`${PAYLOAD}x`), SIGNATURE, publicKey));
  // La stessa firma letta con la chiave di un altro.
  const altered = Buffer.from(SIGNATURE, "base64").toString("utf8").replace("version:1.2.3", "version:9.9.9");
  problem(/commento fidato .* alterata/, () => verify(PAYLOAD, Buffer.from(altered, "utf8").toString("base64"), publicKey));
  // Una firma fatta con un'altra chiave, per la chiave pubblica del repository.
  const other = anotherKey();
  problem(/di un'altra chiave/, () => verify(PAYLOAD, other.signature(PAYLOAD, "timestamp:0\tfile:x"), publicKey));
  // Una firma che non è tale.
  problem(/la firma non è base64/, () => verify(PAYLOAD, "non è base64", publicKey));
});

test("il plugin dell'updater verifica lo stesso: la sua coppia e la sua firma di prova", () => {
  const result = verify(Buffer.from("test"), encode(PLUGIN_SIGNATURE), encode(PLUGIN_PUBLIC_KEY));
  assert.equal(result.version, "2.0.0");
  problem(/non corrisponde a questo file/, () =>
    verify(Buffer.from("tesu"), encode(PLUGIN_SIGNATURE), encode(PLUGIN_PUBLIC_KEY)));
  problem(/di un'altra chiave/, () => verify(Buffer.from("test"), encode(PLUGIN_SIGNATURE), PUBLIC_KEY));
});

test("una firma `Ed` verifica il file letto per intero, com'è nel formato di minisign", () => {
  const other = anotherKey();
  const signature = other.signature(PAYLOAD, "timestamp:0\tfile:Totum_1.2.3_amd64.deb\tversion:1.2.3");
  assert.equal(parseSignature(signature).algorithm, "Ed");
  assert.deepEqual(verify(PAYLOAD, signature, other.publicKey), {
    trustedComment: "timestamp:0\tfile:Totum_1.2.3_amd64.deb\tversion:1.2.3",
    version: "1.2.3",
  });
  problem(/non corrisponde a questo file/, () => verify(PAYLOAD.subarray(1), signature, other.publicKey));
});

test("gli artefatti dei tre sistemi, dove li lascia la CLI e con i nomi della release", () => {
  const root = "/prodotti/bundle";
  const artifacts = releaseArtifacts({ os: "macos", version: "0.1.0-beta.1", root, target: "universal-apple-darwin" });
  assert.deepEqual(artifacts, [
    {
      path: join(root, "dmg", "Totum_0.1.0-beta.1_universal.dmg"),
      name: "Totum_0.1.0-beta.1_universal.dmg",
      updater: false,
      signature: null,
    },
    {
      path: join(root, "macos", "Totum.app.tar.gz"),
      name: "Totum_0.1.0-beta.1_universal.app.tar.gz",
      updater: true,
      signature: {
        path: join(root, "macos", "Totum.app.tar.gz.sig"),
        name: "Totum_0.1.0-beta.1_universal.app.tar.gz.sig",
      },
    },
  ]);
  // L'architettura nel nome viene dal target; senza target macOS non ha nomi.
  for (const [target, arch] of [["aarch64-apple-darwin", "aarch64"], ["x86_64-apple-darwin", "x64"]]) {
    const [dmg] = releaseArtifacts({ os: "macos", version: "1.0.0", root, target });
    assert.equal(dmg.name, `Totum_1.0.0_${arch}.dmg`);
  }
  problem(/serve il target/, () => releaseArtifacts({ os: "macos", version: "1.0.0", root }));
  problem(/non è un target di macOS/, () =>
    releaseArtifacts({ os: "macos", version: "1.0.0", root, target: "x86_64-unknown-linux-gnu" }));
  assert.deepEqual(releaseArtifacts({ os: "windows", version: "1.0.0", root }).map((each) => each.name), [
    "Totum_1.0.0_x64-setup.exe",
  ]);
  const linux = releaseArtifacts({ os: "linux", version: "1.0.0", root });
  assert.deepEqual(linux.map((each) => each.path), [
    join(root, "deb", "Totum_1.0.0_amd64.deb"),
    join(root, "appimage", "Totum_1.0.0_amd64.AppImage"),
  ]);
  assert.deepEqual(linux.map((each) => each.signature.name), [
    "Totum_1.0.0_amd64.deb.sig",
    "Totum_1.0.0_amd64.AppImage.sig",
  ]);
  assert.ok(linux.every((each) => each.updater));
  problem(/non è macOS, Linux o Windows/, () => releaseArtifacts({ os: "freebsd", version: "1.0.0", root }));
  // I file singoli sono dell'updater, con la firma accanto.
  assert.deepEqual(artifactsOfFiles(["/tmp/probe.txt"]), [
    {
      path: "/tmp/probe.txt",
      name: "probe.txt",
      updater: true,
      signature: { path: "/tmp/probe.txt.sig", name: "probe.txt.sig" },
    },
  ]);
});

test("la chiave pubblica del repository: il posto c'è, e finché è vuota lo dice", (t) => {
  const base = JSON.parse(readFileSync(join(tauriDir, "tauri.conf.json"), "utf8"));
  // Fino a che il proprietario non genera la chiave (docs/release.md) il posto
  // è vuoto, e il controllo di un rilascio si ferma qui.
  if (base.plugins?.updater?.pubkey === "") {
    problem(/plugins\.updater\.pubkey manca o è vuota: genera la chiave.*(docs\/release\.md)/, () =>
      updaterPublicKey());
  } else {
    assert.equal(updaterPublicKey().algorithm, "Ed");
  }
  // La chiave di prova in un file di prova, e una che non è una chiave.
  const directory = mkdtempSync(join(tmpdir(), "totum-updater-key-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const config = (document) => {
    const file = join(directory, "tauri.conf.json");
    writeFileSync(file, typeof document === "string" ? document : JSON.stringify(document));
    return file;
  };
  assert.equal(updaterPublicKey(config({ plugins: { updater: { pubkey: PUBLIC_KEY } } })).keyId.toString("hex"), "5f8dfe080ac5a241");
  problem(/plugins\.updater\.pubkey manca o è vuota/, () => updaterPublicKey(config({ plugins: {} })));
  problem(/plugins\.updater\.pubkey manca o è vuota/, () => updaterPublicKey(config({ plugins: { updater: { pubkey: " " } } })));
  problem(/non si legge come JSON/, () => updaterPublicKey(config("{")));
  problem(/plugins\.updater\.pubkey: la chiave pubblica dell'updater non è base64/, () =>
    updaterPublicKey(config({ plugins: { updater: { pubkey: "non è base64" } } })));
});

test("gli artefatti che mancano e le firme che non verificano, con la versione che devono dichiarare", (t) => {
  const publicKey = parsePublicKey(PUBLIC_KEY);
  const linux = bundle(t, { os: "linux" });
  assert.deepEqual(missingArtifacts(linux), []);
  assert.deepEqual(verifyArtifacts(linux, { publicKey, version: "1.2.3" }), []);
  assert.deepEqual(verifyArtifacts(linux, { publicKey }), []);
  // La versione dichiarata è un'altra, o manca.
  assert.deepEqual(verifyArtifacts(linux, { publicKey, version: "1.2.4" }), [
    "Totum_1.2.3_amd64.deb: la firma dichiara la versione 1.2.3, non 1.2.4",
    "Totum_1.2.3_amd64.AppImage: la firma dichiara la versione 1.2.3, non 1.2.4",
  ]);
  const other = anotherKey();
  writeFileSync(linux[0].signature.path, other.signature(PAYLOAD, "timestamp:0\tfile:x"));
  assert.deepEqual(verifyArtifacts(linux, { publicKey, version: "1.2.3" }), [
    "Totum_1.2.3_amd64.deb: la firma è di un'altra chiave: non è quella pubblica in plugins.updater.pubkey",
  ]);
  // Senza versione dichiarata, con la versione pretesa.
  writeFileSync(linux[1].signature.path, other.signature(PAYLOAD, "timestamp:0\tfile:x"));
  assert.deepEqual(verifyArtifacts([linux[1]], { publicKey: parsePublicKey(other.publicKey), version: "1.2.3" }), [
    "Totum_1.2.3_amd64.AppImage: la firma dichiara la versione nessuna, non 1.2.3",
  ]);
  // Un file cambiato dopo la firma: la firma buona è tornata sul secondo.
  writeFileSync(linux[1].signature.path, SIGNATURE);
  writeFileSync(linux[1].path, Buffer.from("un altro pacchetto"));
  assert.deepEqual(verifyArtifacts([linux[1]], { publicKey }), ["Totum_1.2.3_amd64.AppImage: la firma non corrisponde a questo file"]);
  // Che manca, o non è un file.
  rmSync(linux[0].signature.path);
  mkdirSync(linux[1].path.replace(/AppImage$/, "cartella"), { recursive: true });
  const paths = [linux[0], { ...linux[1], path: linux[1].path.replace(/AppImage$/, "cartella") }];
  assert.deepEqual(missingArtifacts(paths), [
    `la firma Totum_1.2.3_amd64.deb.sig manca o non è un file: ${linux[0].signature.path}`,
    `l'artefatto Totum_1.2.3_amd64.AppImage manca o non è un file: ${paths[1].path}`,
  ]);
  assert.deepEqual(verifyArtifacts(paths, { publicKey }), [
    `Totum_1.2.3_amd64.deb: la firma Totum_1.2.3_amd64.deb.sig non si legge: ${linux[0].signature.path} (ENOENT: no such file or directory, open '${linux[0].signature.path}')`,
    `Totum_1.2.3_amd64.AppImage: l'artefatto Totum_1.2.3_amd64.AppImage non si legge: ${paths[1].path} (EISDIR: illegal operation on a directory, read)`,
  ]);
  // L'archivio di macOS, che la CLI nomina senza versione, e il DMG, che non è dell'updater.
  const macos = bundle(t, { os: "macos" });
  assert.deepEqual(verifyArtifacts(macos, { publicKey, version: "1.2.3" }), []);
  rmSync(macos[1].path);
  assert.equal(missingArtifacts(macos).length, 1);
});

test("le somme di controllo, nel formato di sha256sum e con i nomi della release", (t) => {
  const macos = bundle(t, { os: "macos" });
  const sum = (path) => createHash("sha256").update(readFileSync(path)).digest("hex");
  assert.equal(sha256Of(macos[0].path), "a5e70f4330cb355ffec6de44e16a73a7493f54811b9bdbda30bce77f9ab49467");
  assert.equal(
    checksumsText(macos),
    `${sum(macos[0].path)}  Totum_1.2.3_universal.dmg\n` +
      `${sum(macos[1].path)}  Totum_1.2.3_universal.app.tar.gz\n` +
      `${sum(macos[1].signature.path)}  Totum_1.2.3_universal.app.tar.gz.sig\n`,
  );
  rmSync(macos[0].path);
  problem(/il file da sommare non si legge/, () => checksumsText(macos));
});

test("l'overlay del rilascio accende gli artefatti dell'updater, e soltanto lui", () => {
  const overlay = JSON.parse(readFileSync(join(appDir, releaseConfig), "utf8"));
  assert.deepEqual(overlay, { bundle: { createUpdaterArtifacts: true } });
  assert.equal(releaseConfig, "src-tauri/tauri.release.conf.json");
  // L'overlay di DA7a non lo accende: costruisce anche i pacchetti della CI,
  // senza segreti; porta l'identità della firma ad hoc di macOS e, da DA7e, il
  // plist dell'agente di avvio del daemon, che il controllo dei pacchetti
  // pretende in `Contents/Library/LaunchAgents/` com'è nel repository.
  const package_ = JSON.parse(readFileSync(join(appDir, "src-tauri/tauri.package.conf.json"), "utf8"));
  assert.equal(package_.bundle.createUpdaterArtifacts, undefined);
  assert.deepEqual(package_.bundle.macOS, {
    signingIdentity: "-",
    files: { [AGENT_PLIST]: AGENT_PLIST_SOURCE },
  });
});

test("la riga di comando: un modo per volta, con le opzioni del modo", (t) => {
  const linux = bundle(t, { os: "linux" });
  const directory = mkdtempSync(join(tmpdir(), "totum-release-cli-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const config = join(directory, "tauri.conf.json");
  writeFileSync(config, JSON.stringify({ plugins: { updater: { pubkey: PUBLIC_KEY } } }));
  // La chiave: quella di prova vale; quella del repository, finché il
  // proprietario non la genera, è vuota e lo dice.
  const checked = run("--check-pubkey", "--config", config);
  assert.equal(checked.code, 0);
  assert.match(checked.stdout, /chiave Ed25519 di minisign \(identificatore 5f8dfe080ac5a241\)/);
  const empty = run("--check-pubkey");
  if (JSON.parse(readFileSync(join(tauriDir, "tauri.conf.json"), "utf8")).plugins.updater.pubkey === "") {
    assert.equal(empty.code, 1);
    assert.match(empty.stderr, /^release-artifacts: .*plugins\.updater\.pubkey manca o è vuota/m);
  } else {
    assert.equal(empty.code, 0, empty.stderr);
  }
  // L'elenco, che `--verify` e `--checksums` rileggono.
  const listed = run("--list", "--os", "linux", "--version", "1.2.3", "--root", join(linux[0].path, "..", ".."));
  assert.equal(listed.code, 0);
  const list = join(directory, "artifacts.json");
  writeFileSync(list, listed.stdout);
  assert.deepEqual(JSON.parse(listed.stdout), linux);
  // Le firme, dall'elenco e dai file.
  for (const args of [
    ["--verify", "--artifacts", list, "--config", config, "--version", "1.2.3"],
    ["--verify", "--config", config, "--version", "1.2.3", linux[0].path, linux[1].path],
  ]) {
    const verified = run(...args);
    assert.equal(verified.code, 0, verified.stderr);
    assert.match(verified.stdout, /Le 2 firme verificano/);
  }
  const wrong = run("--verify", "--artifacts", list, "--config", config, "--version", "9.9.9");
  assert.equal(wrong.code, 1);
  assert.match(wrong.stderr, /la firma dichiara la versione 1\.2\.3, non 9\.9\.9/);
  const unsigned = run("--verify", "--config", config, join(directory, "probe.txt"));
  assert.equal(unsigned.code, 1);
  assert.match(unsigned.stderr, /l'artefatto probe\.txt manca o non è un file/);
  // Le somme.
  const out = join(directory, "SHA256SUMS-linux.txt");
  const sums = run("--checksums", "--artifacts", list, "--out", out);
  assert.equal(sums.code, 0, sums.stderr);
  assert.equal(readFileSync(out, "utf8"), checksumsText(linux));
  assert.match(sums.stdout, /^[0-9a-f]{64}  Totum_1\.2\.3_amd64\.deb\n/);
  // L'uso: due modi, nessuno, un'opzione di un altro modo, un file che non è un elenco.
  const usage = /^release-artifacts: .*\nUso: /m;
  for (const args of [
    [],
    ["--verify", "--checksums"],
    ["--verify", "--out", out, linux[0].path],
    ["--list", "--os", "macos", "--version", "1.2.3", "--root", directory],
    ["--list", "--os", "linux", "--version", "1.2.3"],
    ["--verify", "--artifacts", list, linux[0].path],
    ["--verify"],
    ["--checksums", "--artifacts", config, "--out", out],
    ["--check-pubkey", "--version", "1.2.3"],
    ["--checksums", "--artifacts", list],
  ]) {
    const result = run(...args);
    assert.equal(result.code, 2, args.join(" "));
    assert.match(result.stderr, usage, args.join(" "));
  }
  const help = run("--help");
  assert.equal(help.code, 0);
  assert.match(help.stdout, /^Uso: node scripts\/release-artifacts\.mjs --check-pubkey/);
});
