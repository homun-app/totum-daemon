// Le voci di una cartella nella forma dell'elenco di un archivio, per i
// controlli di `package-check.mjs`: `{ path, kind, executable }`, con i
// percorsi relativi alla cartella. `executable` vale sempre su Windows, dove
// non c'è il bit: lì si guarda soltanto al nome.

import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";

import { Failure } from "./cli.mjs";

// Le voci dirette di una cartella (senza discendere).
export function listDirectory(root) {
  const entries = [];
  try {
    const listed = readdirSync(root, { withFileTypes: true });
    for (const entry of listed) {
      const kind = entry.isSymbolicLink()
        ? "symlink"
        : entry.isDirectory()
          ? "dir"
          : entry.isFile()
            ? "file"
            : "other";
      entries.push({
        path: entry.name,
        kind,
        executable:
          kind !== "file"
            ? false
            : process.platform === "win32" ||
              (statSync(join(root, entry.name)).mode & 0o111) !== 0,
      });
    }
  } catch (error) {
    throw new Failure(`la cartella non si legge: ${root} (${error.message})`);
  }
  return entries.sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
}

// Il testo di un file, oppure un `Failure` che dice quale.
export function readText(file) {
  try {
    return readFileSync(file, "utf8");
  } catch (error) {
    throw new Failure(`il file non si legge: ${file} (${error.message})`);
  }
}
