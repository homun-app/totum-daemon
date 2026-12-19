// Il contenuto di un pacchetto `.deb` senza dipendenze: un archivio `ar` con
// `debian-binary`, `control.tar.*` e `data.tar.*`. Di `data.tar` si leggono
// le voci (percorso, tipo, modo, dati); di `control.tar` i campi del file
// `control` e le voci — anche gli script del manutentore (DA7f).
// `data.tar.gz` — la compressione predefinita di Tauri —,
// `data.tar.zst` e `data.tar` si decomprimono con `zlib` di Node; con le
// altre compressioni di Tauri (`xz`, `bzip2`) l'archivio tar lo dà
// `dpkg-deb`, che c'è dove quei pacchetti si costruiscono.

import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { gunzipSync, zstdDecompressSync } from "node:zlib";

import { Failure } from "./cli.mjs";

const BLOCK = 512;

// I membri di un archivio `ar`: `{ name, data }`. Legge i nomi con e senza
// la barra finale di GNU, la tabella dei nomi lunghi di GNU (`//` e
// `/offset`) e i nomi lunghi di BSD (`#1/lunghezza`).
export function readAr(buffer) {
  if (buffer.length < 8 || buffer.toString("latin1", 0, 8) !== "!<arch>\n") {
    throw new Failure("non è un archivio ar: un .deb lo è");
  }
  const members = [];
  let names = null;
  let offset = 8;
  while (offset + 60 <= buffer.length) {
    const header = buffer.subarray(offset, offset + 60).toString("latin1");
    if (header.slice(58) !== "`\n") {
      throw new Failure(`archivio ar: intestazione non valida al byte ${offset}`);
    }
    const field = (from, to) => header.slice(from, to).trim();
    const size = Number(field(48, 58));
    if (!Number.isInteger(size) || size < 0) {
      throw new Failure(`archivio ar: dimensione non valida al byte ${offset}`);
    }
    const start = offset + 60;
    const end = start + size;
    if (end > buffer.length) throw new Failure("archivio ar: membro troncato");
    let name = field(0, 16);
    let data = buffer.subarray(start, end);
    if (name.startsWith("#1/")) {
      // BSD: il nome vero sta in testa ai dati.
      const length = Number(name.slice(3));
      if (!Number.isInteger(length) || length < 0 || length > size) {
        throw new Failure(`archivio ar: nome lungo non valido al byte ${offset}`);
      }
      name = buffer.toString("latin1", start, start + length).replace(/\0+$/, "");
      data = buffer.subarray(start + length, end);
    } else if (name === "//") {
      names = data.toString("latin1");
      name = "";
    } else if (name === "/") {
      name = "";
    } else if (name.startsWith("/")) {
      // GNU: l'offset del nome nella tabella; ogni nome finisce con "/\n".
      const from = Number(name.slice(1));
      const to = names === null ? -1 : names.indexOf("\n", from);
      if (names === null || !Number.isInteger(from) || to === -1) {
        throw new Failure("archivio ar: nome lungo senza la tabella dei nomi");
      }
      name = names.slice(from, to).replace(/\/$/, "");
    } else {
      name = name.replace(/\/$/, "");
    }
    if (name !== "") members.push({ name, data });
    // I dati sono riempiti fino a un numero pari di byte.
    offset = start + Math.ceil(size / 2) * 2;
  }
  if (offset !== buffer.length) throw new Failure("archivio ar: membro troncato");
  return members;
}

// Un campo numerico di un'intestazione tar: ottale con spazi o NUL finali,
// oppure base 256 (il primo byte col bit alto) per i valori grandi.
function number(field) {
  if (field.length > 0 && (field[0] & 0x80) !== 0) {
    let value = BigInt(field[0] & 0x7f);
    for (const byte of field.subarray(1)) value = (value << 8n) | BigInt(byte);
    return Number(value);
  }
  const text = field.toString("latin1").replace(/\0[\s\S]*$/, "").trim();
  if (text === "") return 0;
  if (!/^[0-7]+$/.test(text)) {
    throw new Failure(`archivio tar: non è un numero: "${text}"`);
  }
  return parseInt(text, 8);
}

// Il `path` di un'intestazione estesa di pax, se c'è: i record sono
// `<lunghezza> chiave=valore\n` e la lunghezza conta il record intero.
function paxPath(data) {
  const text = data.toString("utf8");
  let offset = 0;
  while (offset < text.length) {
    const space = text.indexOf(" ", offset);
    const length = Number(text.slice(offset, space));
    if (space === -1 || !Number.isInteger(length) || length <= 0) return null;
    const record = text.slice(space + 1, offset + length);
    if (record.startsWith("path=")) return record.slice(5, -1);
    offset += length;
  }
  return null;
}

// Un percorso senza `./` iniziale, senza barre iniziali né finali.
export function normalizePath(path) {
  return path.replace(/^(?:\.\/)+/, "").replace(/^\/+/, "").replace(/\/+$/, "");
}

// Le voci di un archivio tar: `{ path, kind, mode, size, link, data }`, con
// il percorso normalizzato. Legge i formati ustar e GNU, i nomi lunghi di
// GNU (`L`, `K`) e le intestazioni estese di pax (`x`).
export function readTar(buffer) {
  const entries = [];
  let pending = { path: null, link: null };
  let finished = false;
  let offset = 0;
  while (offset + BLOCK <= buffer.length) {
    const header = buffer.subarray(offset, offset + BLOCK);
    if (header.every((byte) => byte === 0)) {
      finished = true;
      break;
    }
    const text = (from, to) => header.toString("latin1", from, to).replace(/\0[\s\S]*$/, "");
    const size = number(header.subarray(124, 136));
    const start = offset + BLOCK;
    const end = start + size;
    if (end > buffer.length) throw new Failure("archivio tar: voce troncata");
    const data = buffer.subarray(start, end);
    offset = start + Math.ceil(size / BLOCK) * BLOCK;
    const type = String.fromCharCode(header[156]);
    if (type === "L" || type === "K") {
      const name = data.toString("utf8").replace(/\0+$/, "");
      if (type === "L") pending.path = name;
      else pending.link = name;
      continue;
    }
    if (type === "x") {
      pending.path = paxPath(data) ?? pending.path;
      continue;
    }
    if (type === "g") continue;
    const name = text(0, 100);
    const prefix = text(257, 263).trim() === "ustar" ? text(345, 500) : "";
    const link = pending.link ?? text(157, 257);
    let path = pending.path ?? (prefix === "" ? name : `${prefix}/${name}`);
    const directory = path.endsWith("/");
    pending = { path: null, link: null };
    path = normalizePath(path);
    if (path === "") continue;
    const kind = directory
      ? "dir"
      : type === "0" || type === "\0" || type === "7"
        ? "file"
        : type === "5"
          ? "dir"
          : type === "2"
            ? "symlink"
            : type === "1"
              ? "hardlink"
              : "other";
    entries.push({
      path,
      kind,
      mode: number(header.subarray(100, 108)),
      size,
      link,
      data,
    });
  }
  // Un archivio tar finisce con due blocchi zero: senza, è troncato.
  if (!finished) throw new Failure("archivio tar: manca la fine dell'archivio");
  return entries;
}

// L'archivio tar di un membro di un `.deb`, decompresso.
function tarOf(member, file, toolOption) {
  const { name, data } = member;
  if (/\.(xz|bz2)$/.test(name)) {
    const result = spawnSync("dpkg-deb", [toolOption, file], {
      maxBuffer: 1024 * 1024 * 1024,
    });
    if (result.error !== undefined || result.status !== 0) {
      throw new Failure(
        `"${name}" usa una compressione che Node non legge e dpkg-deb non ha risposto: ` +
          "serve dpkg (Linux), oppure la compressione predefinita di Tauri (gzip)",
      );
    }
    return result.stdout;
  }
  if (/\.zst$/.test(name) && typeof zstdDecompressSync !== "function") {
    throw new Failure(
      `"${name}" è compresso con zstd e questa versione di Node non lo legge ` +
        "(serve Node 22.15 o 23.8)",
    );
  }
  try {
    if (/\.gz$/.test(name)) return gunzipSync(data);
    if (/\.zst$/.test(name)) return zstdDecompressSync(data);
    return data;
  } catch (error) {
    throw new Failure(`"${name}" non si decomprime: ${error.message}`);
  }
}

// I campi del file `control` di un pacchetto Debian — `Chiave: valore`, uno
// per riga — e il primo quando una chiave si ripete.
export function controlFields(text) {
  const fields = {};
  for (const line of text.split(/\r?\n/)) {
    const field = /^([A-Za-z][A-Za-z0-9-]*):\s*(.*)$/.exec(line);
    if (field !== null && !(field[1] in fields)) fields[field[1]] = field[2].trim();
  }
  return fields;
}

// Il contenuto di un pacchetto `.deb`: le voci di `data.tar`, i campi del
// file `control` di `control.tar` e, in `scripts`, tutte le voci di
// `control.tar` — `control`, `md5sums` e gli script del manutentore che il
// bundler vi copia (DA7f), con il loro bit di esecuzione.
export function readDeb(file) {
  let buffer;
  try {
    buffer = readFileSync(file);
  } catch (error) {
    throw new Failure(`il pacchetto non si legge: ${file} (${error.message})`);
  }
  const members = readAr(buffer);
  const member = (prefix) =>
    members.find(
      (candidate) =>
        candidate.name === prefix || candidate.name.startsWith(`${prefix}.`),
    );
  const format = members.find((candidate) => candidate.name === "debian-binary");
  if (format === undefined || format.data.toString("latin1").trim() !== "2.0") {
    throw new Failure(`${file}: non è un pacchetto .deb (manca debian-binary 2.0)`);
  }
  const data = member("data.tar");
  const control = member("control.tar");
  if (data === undefined || control === undefined) {
    throw new Failure(`${file}: manca ${data === undefined ? "data.tar" : "control.tar"}`);
  }
  const scripts = readTar(tarOf(control, file, "--ctrl-tarfile"));
  const controlFile = scripts.find(
    (entry) => entry.path === "control" && entry.kind === "file",
  );
  return {
    entries: readTar(tarOf(data, file, "--fsys-tarfile")),
    control: controlFields(
      controlFile === undefined ? "" : controlFile.data.toString("utf8"),
    ),
    scripts,
  };
}
