// La versione vive in quattro posti che devono coincidere (DA7a): il
// `[workspace.package]` del `Cargo.toml` della radice — è quella che il daemon
// riporta come `hubVersion` —, il `Cargo.toml` dell'applicazione, `version` di
// `tauri.conf.json` (è quella che l'updater confronta) e `version` di
// `package.json`. Qui si leggono e si confrontano; la riga di comando è
// `check-versions.mjs`.

import { readFileSync } from "node:fs";
import { join } from "node:path";

import { Failure } from "./cli.mjs";
import { readTableVersion } from "./toml.mjs";
import { repoDir } from "./workspace.mjs";

// Una versione semantica (semver 2.0.0), senza il `v` del tag.
export const SEMVER =
  /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*)(?:\.(?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*))*))?(?:\+([0-9a-zA-Z-]+(?:\.[0-9a-zA-Z-]+)*))?$/;

// `version` di un documento JSON, oppure un `Failure`.
export function readJsonVersion(file) {
  let document;
  try {
    document = JSON.parse(readFileSync(file, "utf8"));
  } catch {
    throw new Failure(`il file non si legge come JSON: ${file}`);
  }
  if (typeof document?.version !== "string") {
    throw new Failure(`${file}: "version" manca o non è una stringa`);
  }
  return document.version;
}

// I quattro posti dove vive la versione, nell'ordine in cui la specifica li
// nomina; `read` dà la versione del file o un `Failure` che dice perché non
// si legge. `repo` è la radice del repository.
export function versionSources(repo = repoDir) {
  const desktop = join(repo, "apps", "desktop");
  const tauri = join(desktop, "src-tauri");
  return [
    {
      key: "workspace",
      label: "[workspace.package]",
      file: join(repo, "Cargo.toml"),
      read: (file) => readTableVersion(file, "workspace.package"),
    },
    {
      key: "desktop",
      label: "[package]",
      file: join(tauri, "Cargo.toml"),
      read: (file) => readTableVersion(file, "package"),
    },
    {
      key: "tauri",
      label: "version",
      file: join(tauri, "tauri.conf.json"),
      read: readJsonVersion,
    },
    {
      key: "npm",
      label: "version",
      file: join(desktop, "package.json"),
      read: readJsonVersion,
    },
  ];
}

// La versione di ogni posto: `{ key, label, file, version, problem }`, con
// `problem` quando non si legge o non è una versione semantica.
export function readVersions(repo = repoDir) {
  return versionSources(repo).map((source) => {
    const place = {
      key: source.key,
      label: source.label,
      file: source.file,
      version: null,
      problem: null,
    };
    try {
      place.version = source.read(source.file);
    } catch (error) {
      if (!(error instanceof Failure)) throw error;
      place.problem = error.message;
      return place;
    }
    if (!SEMVER.test(place.version)) {
      place.problem = `${source.file}: "${place.version}" non è una versione semantica`;
      place.version = null;
    }
    return place;
  });
}

// Confronta le versioni dei quattro posti: `{ version, problems }`, dove
// `version` è quella comune oppure `null` se non c'è.
export function compareVersions(places) {
  const problems = places
    .filter((place) => place.problem !== null)
    .map((place) => place.problem);
  if (problems.length > 0) return { version: null, problems };
  const first = places[0];
  const others = places.slice(1);
  if (others.every((place) => place.version === first.version)) {
    return { version: first.version, problems: [] };
  }
  return {
    version: null,
    problems: [
      `le versioni non coincidono: ${places
        .map((place) => `${place.key} "${place.version}"`)
        .join(", ")}`,
    ],
  };
}

// La versione comune ai quattro posti, oppure un `Failure` che dice quale
// posto non coincide o non si legge.
export function commonVersion(repo = repoDir) {
  const result = compareVersions(readVersions(repo));
  if (result.version === null) {
    throw new Failure(result.problems.join("\n"));
  }
  return result.version;
}

// Se un tag di rilascio è `v` seguito dalla versione: `null` quando lo è,
// altrimenti il problema.
export function tagProblem(tag, version) {
  return tag === `v${version}`
    ? null
    : `il tag "${tag}" non è "v" seguito dalla versione "${version}"`;
}
