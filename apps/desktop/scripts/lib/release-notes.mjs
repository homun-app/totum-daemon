// Le note di rilascio (DA7c), pure: un file per lingua in
// `src-tauri/resources/release-notes/`, letto e controllato qui come lo legge
// il processo Rust (`src-tauri/src/release_notes.rs`) — stesse regole, dette
// due volte in due lingue — e ridetto in Markdown per il corpo di una release.
// La riga di comando è `release-notes.mjs`.
//
// Un documento è `{ "schemaVersion": 1, "releases": […] }`, con le versioni in
// ordine decrescente; ogni versione ha `version`, `date`, `summary` e `items`,
// e ogni voce `kind` — `integration`, `feature` o `fix` —, `title`, `text` e,
// soltanto per un'integrazione, `agent`, della tabella chiusa degli adapter.

import { readFileSync } from "node:fs";
import { join } from "node:path";

import { Failure } from "./cli.mjs";
import { tauriDir } from "./workspace.mjs";
import { SEMVER } from "./versions.mjs";

export const SCHEMA_VERSION = 1;

// Le lingue incluse, e l'inglese: è la lingua della sezione che va nel corpo
// della release e quella in cui le altre devono potere mancare.
export const LANGUAGES = ["en", "it"];
export const DEFAULT_LANGUAGE = "en";

export const KINDS = ["integration", "feature", "fix"];
export const AGENTS = ["claude-code", "zcode"];

// I titoli inglesi delle sezioni del corpo della release, per genere.
const SECTIONS = { integration: "Integrations", feature: "Features", fix: "Fixes" };

// La cartella delle note del repository.
export const notesDirectory = join(tauriDir, "resources", "release-notes");

// Il file di una lingua.
export const notesFile = (language, directory = notesDirectory) =>
  join(directory, `${language}.json`);

// La precedenza di semver 2.0.0: negativa se `a` viene prima di `b`, zero se
// equivalgono, positiva altrimenti. I numeri vengono prima delle lettere, una
// lista di identificatori più corta viene prima, i metadati di build non
// contano. Entrambe devono essere versioni semantiche.
export function compareVersions(a, b) {
  const identifiers = (version) => {
    // Il quarto gruppo del pattern è il pre-rilascio, il quinto i metadati.
    const pre = SEMVER.exec(version)[4];
    if (pre === undefined) return null;
    return pre.split(".").map((identifier) => (/^\d+$/.test(identifier) ? Number(identifier) : identifier));
  };
  const core = (version) => SEMVER.exec(version).slice(1, 4).map(Number);
  const one = core(a);
  const two = core(b);
  for (let index = 0; index < 3; index += 1) {
    if (one[index] !== two[index]) return Math.sign(one[index] - two[index]);
  }
  const left = identifiers(a);
  const right = identifiers(b);
  // Una versione senza pre-rilascio viene dopo ogni sua pre-rilascio.
  if (left === null || right === null) return Number(left === null) - Number(right === null);
  for (let index = 0; index < Math.min(left.length, right.length); index += 1) {
    const first = left[index];
    const second = right[index];
    if (first === second) continue;
    if (typeof first === "number" && typeof second === "number") return Math.sign(first - second);
    // Un numero viene prima di un identificatore con lettere.
    if (typeof first === "number") return -1;
    if (typeof second === "number") return 1;
    return first < second ? -1 : 1;
  }
  return Math.sign(left.length - right.length);
}

// Una data di calendario in forma `YYYY-MM-DD`.
export function isCalendarDate(date) {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(date)) return false;
  const [year, month, day] = date.split("-").map(Number);
  if (month < 1 || month > 12 || day < 1) return false;
  const leap = year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
  const days = [31, leap ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
  return day <= days[month - 1];
}

// Le regole di un documento di note: i problemi trovati, nessuno quando è
// quello atteso. `where` nomina il file nei messaggi.
export function problemsOf(document, where) {
  const problems = [];
  if (document === null || typeof document !== "object" || Array.isArray(document)) {
    return [`${where}: non è un oggetto`];
  }
  const keys = Object.keys(document);
  for (const key of keys) {
    if (!["schemaVersion", "releases"].includes(key)) problems.push(`${where}: campo sconosciuto "${key}"`);
  }
  if (document.schemaVersion !== SCHEMA_VERSION) {
    problems.push(`${where}: lo schema è ${JSON.stringify(document.schemaVersion)}, non ${SCHEMA_VERSION}`);
    return problems;
  }
  if (!Array.isArray(document.releases)) {
    problems.push(`${where}: "releases" non è una lista`);
    return problems;
  }
  let previous = null;
  document.releases.forEach((release, index) => {
    const at = `${where}: release ${index}`;
    if (release === null || typeof release !== "object" || Array.isArray(release)) {
      problems.push(`${at}: non è un oggetto`);
      return;
    }
    for (const key of Object.keys(release)) {
      if (!["version", "date", "summary", "items"].includes(key)) {
        problems.push(`${at}: campo sconosciuto "${key}"`);
      }
    }
    const version = release.version;
    const named = typeof version === "string" ? `release ${version}` : at;
    if (typeof version !== "string" || !SEMVER.test(version)) {
      problems.push(`${at}: la versione non è semantica`);
      return;
    }
    // Dal più recente al più antico, senza ripetizioni.
    if (previous !== null && compareVersions(version, previous) >= 0) {
      problems.push(`${where}: ${named} non viene dopo ${previous}`);
    }
    previous = version;
    if (!isCalendarDate(release.date)) {
      problems.push(`${where}: ${named}: "${release.date}" non è una data di calendario (YYYY-MM-DD)`);
    }
    if (typeof release.summary !== "string" || release.summary.trim() === "") {
      problems.push(`${where}: ${named}: il riassunto è vuoto`);
    }
    if (!Array.isArray(release.items)) {
      problems.push(`${where}: ${named}: "items" non è una lista`);
      return;
    }
    release.items.forEach((item, position) => {
      const voce = `${where}: ${named}: voce ${position}`;
      if (item === null || typeof item !== "object" || Array.isArray(item)) {
        problems.push(`${voce}: non è un oggetto`);
        return;
      }
      for (const key of Object.keys(item)) {
        if (!["kind", "title", "text", "agent"].includes(key)) {
          problems.push(`${voce}: campo sconosciuto "${key}"`);
        }
      }
      if (!KINDS.includes(item.kind)) problems.push(`${voce}: genere "${item.kind}" sconosciuto`);
      if (typeof item.title !== "string" || item.title.trim() === "") {
        problems.push(`${voce}: il titolo è vuoto`);
      }
      if (typeof item.text !== "string" || item.text.trim() === "") {
        problems.push(`${voce}: il testo è vuoto`);
      }
      if (item.agent !== undefined) {
        if (!AGENTS.includes(item.agent)) {
          problems.push(`${voce}: agente "${item.agent}" fuori dalla tabella chiusa`);
        }
        if (item.kind !== "integration") {
          problems.push(`${voce}: soltanto un'integrazione può avere l'agente`);
        }
      }
    });
  });
  return problems;
}

// Ciò che le due lingue devono raccontare allo stesso modo: le stesse
// versioni nello stesso ordine, e per ciascuna la stessa data, le stesse voci
// per genere e agente. Cambiano soltanto i testi.
export function parityProblems(one, other, where) {
  const problems = [];
  const releases = (document) => (Array.isArray(document?.releases) ? document.releases : []);
  const versions = (document) => releases(document).map((release) => release?.version);
  if (JSON.stringify(versions(one)) !== JSON.stringify(versions(other))) {
    problems.push(`${where}: le due lingue non hanno le stesse versioni nello stesso ordine`);
    return problems;
  }
  releases(one).forEach((release, index) => {
    const translated = releases(other)[index];
    if (release.date !== translated.date) {
      problems.push(`${where}: release ${release.version}: la data cambia fra le lingue`);
    }
    const shape = (each) =>
      (Array.isArray(each.items) ? each.items : []).map((item) => [item?.kind, item?.agent ?? null]);
    if (JSON.stringify(shape(release)) !== JSON.stringify(shape(translated))) {
      problems.push(
        `${where}: release ${release.version}: le voci cambiano di numero, genere o agente fra le lingue`,
      );
    }
  });
  return problems;
}

// Legge il file di una lingua: `{ document, problems }`, con i problemi quando
// non si legge o non è valido.
export function readLanguage(language, directory = notesDirectory) {
  const file = notesFile(language, directory);
  let document;
  try {
    document = JSON.parse(readFileSync(file, "utf8"));
  } catch (error) {
    return { file, document: null, problems: [`${file}: non si legge come JSON (${error.message})`] };
  }
  return { file, document, problems: problemsOf(document, file) };
}

// Controlla le note di ogni lingua e la loro concordanza: devono esserci in
// tutte le lingue incluse. `version`, se data, è la versione che sta per
// uscire: deve essere la prima, con almeno una voce. Restituisce i problemi,
// nessuno quando tutto è in ordine.
export function checkNotes({ version = null, directory = notesDirectory } = {}) {
  const problems = [];
  const read = Object.fromEntries(
    LANGUAGES.map((language) => [language, readLanguage(language, directory)]),
  );
  for (const found of Object.values(read)) problems.push(...found.problems);
  const english = read[DEFAULT_LANGUAGE].document;
  if (english !== null && english.schemaVersion === SCHEMA_VERSION) {
    for (const language of LANGUAGES.filter((each) => each !== DEFAULT_LANGUAGE)) {
      const other = read[language].document;
      if (other !== null && other.schemaVersion === SCHEMA_VERSION) {
        problems.push(...parityProblems(english, other, `${language}.json rispetto a en.json`));
      }
    }
  }
  if (version !== null && english !== null && Array.isArray(english.releases)) {
    const first = english.releases[0];
    if (first?.version !== version) {
      problems.push(`la prima release è ${JSON.stringify(first?.version)}, non ${version}`);
    } else if (!Array.isArray(first.items) || first.items.length === 0) {
      problems.push(`la release ${version} non ha voci: le note si scrivono nella PR che prepara il rilascio`);
    }
  }
  return problems;
}

// La sezione inglese di una versione, in Markdown per il corpo della release:
// il riassunto e le voci raggruppate per genere, ciascuna col titolo in grassetto.
// `language` sceglie un'altra lingua inclusa; la versione che manca è un errore.
export function releaseSection(version, { language = DEFAULT_LANGUAGE, directory = notesDirectory } = {}) {
  const { file, document, problems } = readLanguage(language, directory);
  if (problems.length > 0) throw new Failure(problems.join("\n"));
  const release = document.releases.find((each) => each.version === version);
  if (release === undefined) {
    throw new Failure(`${file}: la release ${version} non c'è`);
  }
  const lines = [release.summary, ""];
  for (const [kind, heading] of Object.entries(SECTIONS)) {
    const items = release.items.filter((item) => item.kind === kind);
    if (items.length === 0) continue;
    lines.push(`## ${heading}`, "");
    for (const item of items) lines.push(`- **${item.title}** — ${item.text}`);
    lines.push("");
  }
  return `${lines.join("\n").trimEnd()}\n`;
}
