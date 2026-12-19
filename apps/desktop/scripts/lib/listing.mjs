// Le voci di una cartella nella forma dell'elenco di un archivio, per i
// controlli di `package-check.mjs`: `{ path, kind, executable }`, con i
// percorsi relativi alla cartella; un collegamento porta anche `link`, la sua
// destinazione così com'è scritta. `executable` vale sempre su Windows, dove
// non c'è il bit: lì si guarda soltanto al nome.

import { readdirSync, readFileSync, readlinkSync, statSync } from "node:fs";
import { join } from "node:path";

import { Failure } from "./cli.mjs";

// La voce di un elemento di `directory`, con il percorso `path` relativo
// alla radice dell'elenco. Il tipo è quello dell'elemento, senza seguire i
// collegamenti.
function entryOf(dirent, directory, path) {
  const full = join(directory, dirent.name);
  const kind = dirent.isSymbolicLink()
    ? "symlink"
    : dirent.isDirectory()
      ? "dir"
      : dirent.isFile()
        ? "file"
        : "other";
  let executable = false;
  let link;
  try {
    if (kind === "symlink") link = readlinkSync(full);
    else if (kind === "file") {
      executable = process.platform === "win32" || (statSync(full).mode & 0o111) !== 0;
    }
  } catch (error) {
    throw new Failure(`l'elemento non si legge: ${full} (${error.message})`);
  }
  const entry = { path, kind, executable };
  if (link !== undefined) entry.link = link;
  return entry;
}

// Gli elementi di `directory` e, con `recursive`, delle sue cartelle, con i
// percorsi che iniziano con `prefix`. Non si scende in una cartella raggiunta
// da un collegamento: quella voce è il collegamento.
function walk(directory, prefix, entries, recursive) {
  let listed;
  try {
    listed = readdirSync(directory, { withFileTypes: true });
  } catch (error) {
    throw new Failure(`la cartella non si legge: ${directory} (${error.message})`);
  }
  for (const dirent of listed) {
    const entry = entryOf(dirent, directory, prefix + dirent.name);
    entries.push(entry);
    if (recursive && entry.kind === "dir") {
      walk(join(directory, dirent.name), `${entry.path}/`, entries, recursive);
    }
  }
}

const byPath = (a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0);

// Le voci dirette di una cartella (senza discendere).
export function listDirectory(root) {
  const entries = [];
  walk(root, "", entries, false);
  return entries.sort(byPath);
}

// Tutte le voci di una cartella, radice esclusa e sotto cartelle comprese,
// con i percorsi relativi alla radice: l'albero di un'AppImage estratta.
export function listTree(root) {
  const entries = [];
  walk(root, "", entries, true);
  return entries.sort(byPath);
}

// Il testo di un file, oppure un `Failure` che dice quale.
export function readText(file) {
  try {
    return readFileSync(file, "utf8");
  } catch (error) {
    throw new Failure(`il file non si legge: ${file} (${error.message})`);
  }
}
