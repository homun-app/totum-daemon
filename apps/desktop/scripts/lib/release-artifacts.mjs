// Gli artefatti del rilascio (DA7b): dove li mette la CLI di Tauri, con quali
// nomi li carica `tauri-action` nella release, le loro firme e le somme di
// controllo. Le prove li leggono da file finti; il workflow di rilascio dai
// pacchetti appena costruiti, prima di considerare concluso un sistema. La
// riga di comando è `release-artifacts.mjs`.
//
// Con `createUpdaterArtifacts: true` la CLI di Tauri 2.13.1 — quella del lock
// — firma, oltre all'archivio di macOS, l'installer NSIS così com'è e, su
// Linux, l'AppImage e il pacchetto Debian così come sono: il plugin installa
// quei file direttamente. L'archivio di macOS lo scrive come
// `Totum.app.tar.gz`, senza versione, e `tauri-action` lo carica come
// `Totum_<versione>_universal.app.tar.gz`.

import { createHash } from "node:crypto";
import { existsSync, readFileSync, statSync } from "node:fs";
import { basename, join } from "node:path";

import { Failure } from "./cli.mjs";
import { parsePublicKey, verify } from "./minisign.mjs";
import { PRODUCT_NAME } from "./package-check.mjs";
import { tauriDir } from "./workspace.mjs";

// Come `tauri-action` chiama l'architettura nel nome dei file di macOS, dal
// target di Tauri.
export const ARCH_OF_TARGET = Object.freeze({
  "universal-apple-darwin": "universal",
  "aarch64-apple-darwin": "aarch64",
  "x86_64-apple-darwin": "x64",
});

// `plugins.updater.pubkey` di un `tauri.conf.json` — il contenuto del file
// `.pub` di `tauri signer generate` —, decodificata. Senza chiave, o con una
// che non è una chiave minisign, è un `Failure`: il rilascio non comincia.
export function updaterPublicKey(file = join(tauriDir, "tauri.conf.json")) {
  let document;
  try {
    document = JSON.parse(readFileSync(file, "utf8"));
  } catch (error) {
    throw new Failure(`${file} non si legge come JSON (${error.message})`);
  }
  const pubkey = document?.plugins?.updater?.pubkey;
  if (typeof pubkey !== "string" || pubkey.trim() === "") {
    throw new Failure(
      `${file}: plugins.updater.pubkey manca o è vuota: genera la chiave degli aggiornamenti ` +
        "come dice docs/release.md e metti lì il contenuto di totum-updater.key.pub",
    );
  }
  try {
    return parsePublicKey(pubkey);
  } catch (error) {
    if (!(error instanceof Failure)) throw error;
    throw new Failure(`${file}: plugins.updater.pubkey: ${error.message}`);
  }
}

// Gli artefatti di un sistema per una versione: `root` è la cartella `bundle`
// dei prodotti della CLI (`<target>/<profilo>/bundle`, oppure `<profilo>/bundle`
// senza `--target`), `target` il target di Tauri, che serve a macOS per il
// nome dell'architettura. Ogni artefatto porta il percorso locale, il nome che
// ha nella release, se è un artefatto dell'updater — e allora ha la sua firma
// `<file>.sig`, con lo stesso nome più `.sig` — e, se sì, la firma.
export function releaseArtifacts({ os, version, root, target = null }) {
  const updater = (path, name) => ({
    path,
    name,
    updater: true,
    signature: { path: `${path}.sig`, name: `${name}.sig` },
  });
  const product = `${PRODUCT_NAME}_${version}`;
  if (os === "macos") {
    if (target === null) throw new Failure("su macOS serve il target di Tauri", 2);
    const arch = ARCH_OF_TARGET[target];
    if (arch === undefined) throw new Failure(`"${target}" non è un target di macOS`, 2);
    return [
      {
        path: join(root, "dmg", `${product}_${arch}.dmg`),
        name: `${product}_${arch}.dmg`,
        updater: false,
        signature: null,
      },
      updater(join(root, "macos", `${PRODUCT_NAME}.app.tar.gz`), `${product}_${arch}.app.tar.gz`),
    ];
  }
  if (os === "windows") {
    const setup = `${product}_x64-setup.exe`;
    return [updater(join(root, "nsis", setup), setup)];
  }
  if (os === "linux") {
    const deb = `${product}_amd64.deb`;
    const appimage = `${product}_amd64.AppImage`;
    return [updater(join(root, "deb", deb), deb), updater(join(root, "appimage", appimage), appimage)];
  }
  throw new Failure(`"${os}" non è macOS, Linux o Windows`, 2);
}

// Gli artefatti che corrispondono a file dati: ognuno è dell'updater e la sua
// firma è accanto. Serve al controllo della chiave, su un file di prova firmato
// sul momento.
export function artifactsOfFiles(files) {
  return files.map((path) => {
    const name = basename(path);
    return { path, name, updater: true, signature: { path: `${path}.sig`, name: `${name}.sig` } };
  });
}

// Il testo di un file, oppure un `Failure` che dice quale non si legge.
function read(file, what) {
  try {
    return readFileSync(file);
  } catch (error) {
    throw new Failure(`${what} non si legge: ${file} (${error.message})`);
  }
}

// Gli artefatti che non ci sono: un file che manca o non è un file, con la
// sua firma quando l'artefatto è dell'updater. Nessuno quando ci sono tutti.
export function missingArtifacts(artifacts) {
  const problems = [];
  const check = (file, what) => {
    if (!existsSync(file) || !statSync(file).isFile()) {
      problems.push(`${what} manca o non è un file: ${file}`);
    }
  };
  for (const artifact of artifacts) {
    check(artifact.path, `l'artefatto ${artifact.name}`);
    if (artifact.signature !== null) check(artifact.signature.path, `la firma ${artifact.signature.name}`);
  }
  return problems;
}

// Le firme degli artefatti dell'updater verificate con la chiave pubblica
// dell'updater e, con `version`, legate a quella versione: ogni firma dichiara
// la versione per cui è stata fatta, come pretenderà il plugin con
// `requireSignedVersion`. I problemi, nessuno quando tutte verificano.
export function verifyArtifacts(artifacts, { publicKey, version = null }) {
  const problems = [];
  for (const artifact of artifacts) {
    if (!artifact.updater) continue;
    try {
      const { version: signed } = verify(
        read(artifact.path, `l'artefatto ${artifact.name}`),
        read(artifact.signature.path, `la firma ${artifact.signature.name}`).toString("utf8"),
        publicKey,
      );
      if (version !== null && signed !== version) {
        problems.push(
          `${artifact.name}: la firma dichiara la versione ${signed ?? "nessuna"}, non ${version}`,
        );
      }
    } catch (error) {
      if (!(error instanceof Failure)) throw error;
      problems.push(`${artifact.name}: ${error.message}`);
    }
  }
  return problems;
}

// La somma SHA-256 di un file, in esadecimale minuscolo.
export function sha256Of(file) {
  return createHash("sha256").update(read(file, "il file da sommare")).digest("hex");
}

// Le somme degli artefatti e delle loro firme, nel formato di `sha256sum`
// (`<somma>  <nome>`), con i nomi che hanno nella release.
export function checksumsText(artifacts) {
  const lines = [];
  for (const artifact of artifacts) {
    lines.push(`${sha256Of(artifact.path)}  ${artifact.name}`);
    if (artifact.signature !== null) {
      lines.push(`${sha256Of(artifact.signature.path)}  ${artifact.signature.name}`);
    }
  }
  return `${lines.join("\n")}\n`;
}
