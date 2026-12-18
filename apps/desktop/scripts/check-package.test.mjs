// Prove della parte pura di `check-package.mjs` (DA7a): un elenco di `.deb`
// completo, uno a cui manca un sidecar e uno con un file estraneo; poi
// l'AppImage, `Totum.app` e la cartella d'installazione di Windows; poi il
// lettore del `.deb` — archivio `ar` e tar — su pacchetti che la prova stessa
// scrive, nei tre stili di `ar` e con le compressioni che Node legge.

import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import * as zlib from "node:zlib";

import { Failure } from "./lib/cli.mjs";
import { controlFields, readAr, readDeb, readTar } from "./lib/deb.mjs";
import {
  APP_BINARY,
  checkAppDir,
  checkAppBundle,
  checkDeb,
  checkExecutables,
  checkInstallDir,
  debName,
  executables,
  fromArchive,
  plistVersion,
} from "./lib/package-check.mjs";
import { SIDECAR_NAMES } from "./lib/sidecars.mjs";

const VERSION = "0.1.0";

const file = (path, executable = false) => ({ path, kind: "file", executable });
const directory = (path) => ({ path, kind: "dir", executable: false });

// L'elenco di un `.deb` completo: i sei eseguibili in `usr/bin`, il file
// `.desktop` e un'icona, che il bundler scrive da sé.
function complete() {
  return [
    directory("usr"),
    directory("usr/bin"),
    file(`usr/bin/${APP_BINARY}`, true),
    ...SIDECAR_NAMES.map((name) => file(`usr/bin/${name}`, true)),
    directory("usr/share"),
    directory("usr/share/applications"),
    file("usr/share/applications/Totum.desktop"),
    directory("usr/share/icons"),
    directory("usr/share/icons/hicolor/128x128/apps"),
    file("usr/share/icons/hicolor/128x128/apps/totum-desktop.png"),
  ];
}

const CONTROL = { Package: "totum", Version: VERSION, Architecture: "amd64" };

// Il messaggio dell'errore che `fn` deve sollevare, `null` se non lo fa.
function message(fn) {
  try {
    fn();
    return null;
  } catch (error) {
    return error instanceof Failure ? error.message : `non è un Failure: ${error}`;
  }
}

test("un .deb completo non ha problemi", () => {
  assert.deepEqual(checkDeb(complete(), { version: VERSION, control: CONTROL }), []);
  assert.equal(debName(VERSION), "Totum_0.1.0_amd64.deb");
  assert.deepEqual(executables(".exe").slice(0, 2), ["totum-desktop.exe", "totum-daemon.exe"]);
});

test("a un .deb a cui manca un sidecar manca il sidecar", () => {
  const listing = complete().filter((entry) => entry.path !== "usr/bin/totum-claude-hook");
  assert.deepEqual(checkDeb(listing, { version: VERSION }), ["manca usr/bin/totum-claude-hook"]);
  const withoutApp = complete().filter((entry) => entry.path !== `usr/bin/${APP_BINARY}`);
  assert.deepEqual(checkDeb(withoutApp, { version: VERSION }), ["manca usr/bin/totum-desktop"]);
});

test("un file estraneo nel .deb è un problema, dentro e fuori usr/bin", () => {
  assert.deepEqual(
    checkDeb([...complete(), file("usr/bin/helper", true)], { version: VERSION }),
    ["inaspettato: usr/bin/helper"],
  );
  assert.deepEqual(
    checkDeb([...complete(), file("usr/lib/totum/leftover")], { version: VERSION }),
    ["inaspettato nel pacchetto: usr/lib/totum/leftover (file)"],
  );
  assert.deepEqual(
    checkDeb(
      [...complete(), { path: "usr/share/icons/link.png", kind: "symlink" }],
      { version: VERSION },
    ),
    ["inaspettato nel pacchetto: usr/share/icons/link.png (symlink)"],
  );
  assert.deepEqual(
    checkDeb([...complete(), file("usr/share/applications/other.sh")], { version: VERSION }),
    ["inaspettato nel pacchetto: usr/share/applications/other.sh (file)"],
  );
});

test("un sidecar o l'applicazione che non sono eseguibili lo dicono", () => {
  const listing = complete().map((entry) =>
    entry.path === "usr/bin/totum-daemon" || entry.path === `usr/bin/${APP_BINARY}`
      ? { ...entry, executable: false }
      : entry,
  );
  assert.deepEqual(checkDeb(listing, { version: VERSION }), [
    "usr/bin/totum-desktop non è eseguibile",
    "usr/bin/totum-daemon non è eseguibile",
  ]);
  const link = complete().map((entry) =>
    entry.path === "usr/bin/totum" ? { ...entry, kind: "symlink" } : entry,
  );
  assert.deepEqual(checkDeb(link, { version: VERSION }), ["usr/bin/totum non è un file (symlink)"]);
});

test("i campi di control: pacchetto totum, versione e architettura", () => {
  assert.deepEqual(
    checkDeb(complete(), {
      version: VERSION,
      control: { Package: "Totum", Version: "9.9.9", Architecture: "arm64" },
    }),
    [
      'il campo Package del pacchetto è "Totum", non "totum"',
      'il campo Version del pacchetto è "9.9.9", non "0.1.0"',
      'il campo Architecture del pacchetto è "arm64", non "amd64"',
    ],
  );
  assert.deepEqual(
    controlFields(
      "Package: totum\nVersion: 0.1.0\nVersion: 9.9.9\n continuazione\nInstalled-Size: 4\n",
    ),
    {
      Package: "totum",
      Version: "0.1.0",
      "Installed-Size": "4",
    },
  );
});

test("una cartella con una sottocartella o un nome non atteso lo dice", () => {
  assert.deepEqual(
    checkExecutables(
      [{ path: "usr/bin/sub/x", kind: "file", executable: true }],
      { directory: "usr/bin", names: ["a"] },
    ),
    ["inaspettato sotto usr/bin: usr/bin/sub/x (file)", "manca usr/bin/a"],
  );
});

test("l'AppImage estratta ha i sei in usr/bin e nient'altro lì", () => {
  const bin = () => executables().map((name) => file(name, true));
  assert.deepEqual(checkAppDir(bin()), []);
  assert.deepEqual(checkAppDir([...bin(), file("helper")]), ["inaspettato: helper"]);
  assert.deepEqual(
    checkAppDir(bin().filter((entry) => entry.path !== "totum")),
    ["manca totum"],
  );
});

test("Totum.app ha i sei in Contents/MacOS e la versione in Info.plist", () => {
  const PLIST = `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>English</string>
	<key>CFBundleShortVersionString</key>
	<string>0.1.0</string>
	<key>CFBundleVersion</key>
	<string>0.1.0</string>
</dict>
</plist>
`;
  const macos = executables().map((name) => file(name, true));
  assert.equal(plistVersion(PLIST), VERSION);
  assert.equal(plistVersion("<plist version=\"1.0\"/>"), null);
  assert.deepEqual(checkAppBundle(macos, { version: VERSION, plist: PLIST }), []);
  assert.deepEqual(checkAppBundle(macos, { version: "9.9.9", plist: PLIST }), [
    'la versione in Info.plist è "0.1.0", non "9.9.9"',
  ]);
  assert.deepEqual(checkAppBundle(macos, { version: VERSION, plist: "<plist/>" }), [
    "Info.plist non dice la versione (CFBundleShortVersionString)",
  ]);
  const withoutHook = macos.filter((entry) => entry.path !== "totum-claude-hook");
  assert.deepEqual(checkAppBundle(withoutHook, { version: VERSION, plist: PLIST }), [
    "manca totum-claude-hook",
  ]);
});

test("la cartella d'installazione di Windows: i sei con .exe, uninstall.exe e nient'altro", () => {
  const installed = () => [...executables(".exe"), "uninstall.exe"].map((name) => file(name, true));
  assert.deepEqual(checkInstallDir(installed()), []);
  assert.deepEqual(checkInstallDir([...installed(), file("leftover.dll", true)]), [
    "inaspettato: leftover.dll",
  ]);
  assert.deepEqual(
    checkInstallDir([...installed(), { path: "runtime", kind: "dir", executable: false }]),
    ["inaspettato: runtime"],
  );
  assert.deepEqual(
    checkInstallDir(installed().filter((entry) => entry.path !== "totum.exe")),
    ["manca totum.exe"],
  );
});

// Da qui: il lettore del `.deb`, su pacchetti che la prova scrive.

const octal = (value, width) => value.toString(8).padStart(width, "0");

function scratch(t) {
  const root = mkdtempSync(join(tmpdir(), "totum-check-package-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  return root;
}

// Un'intestazione tar GNU.
function tarHeader(name, data, entry = {}) {
  const header = Buffer.alloc(512);
  header.write(name, 0, "latin1");
  header.write(`${octal(entry.mode ?? 0o644, 7)}\0`, 100);
  header.write("0000000\0", 108);
  header.write("0000000\0", 116);
  if (entry.base256) {
    // La dimensione in base 256, come fanno tar e dpkg per i valori grandi.
    header[124] = 0x80;
    header.writeUInt32BE(data.length, 132);
  } else {
    header.write(`${octal(data.length, 11)}\0`, 124);
  }
  header.write("00000000000\0", 136);
  header.write("        ", 148);
  header.write(entry.type ?? "0", 156);
  if (entry.link !== undefined) header.write(entry.link, 157, "latin1");
  if (entry.ustar !== false) {
    header.write("ustar ", 257, "latin1");
    header.write(" \0", 263, "latin1");
  }
  if (entry.prefix !== undefined) header.write(entry.prefix, 345, "latin1");
  let sum = 0;
  for (const byte of header) sum += byte;
  header.write(`${octal(sum, 6)}\0 `, 148, "latin1");
  return header;
}

const padded = (data) =>
  Buffer.concat([data, Buffer.alloc((512 - (data.length % 512)) % 512)]);

// Un archivio tar con intestazioni GNU; una voce con `long` è preceduta dal
// nome lungo (`././@LongLink`), una con `pax` da un'intestazione estesa.
function tar(entries) {
  const blocks = [];
  for (const entry of entries) {
    const data = entry.data ?? Buffer.alloc(0);
    if (entry.pax !== undefined) {
      const record = `path=${entry.pax}\n`;
      let length = record.length + 2;
      while (length !== String(length).length + 1 + record.length) length += 1;
      const pax = Buffer.from(`${length} ${record}`, "utf8");
      blocks.push(tarHeader("PaxHeaders/x", pax, { type: "x" }), padded(pax));
    }
    if (entry.long !== undefined) {
      const long = Buffer.from(`${entry.long}\0`, "utf8");
      blocks.push(tarHeader("././@LongLink", long, { type: "L" }), padded(long));
    }
    const name =
      entry.type === "5" && !entry.path.endsWith("/") ? `${entry.path}/` : entry.path;
    blocks.push(tarHeader(entry.name ?? name, data, entry), padded(data));
  }
  blocks.push(Buffer.alloc(1024));
  return Buffer.concat(blocks);
}

// Un archivio `ar` nei tre stili: GNU con i soli nomi corti (la barra
// finale), GNU con la tabella dei nomi lunghi (`//` e `/offset`), BSD (i nomi
// lunghi in testa ai dati, `#1/lunghezza`).
function ar(members, style) {
  const parts = [Buffer.from("!<arch>\n", "latin1")];
  const header = (name, size) => {
    const field = Buffer.alloc(60, 0x20);
    field.write(name, 0, "latin1");
    field.write("0", 16);
    field.write("0", 28);
    field.write("0", 34);
    field.write("100644", 40);
    field.write(String(size), 48);
    field.write("`\n", 58, "latin1");
    return field;
  };
  const member = (name, chunks) => {
    const size = chunks.reduce((sum, chunk) => sum + chunk.length, 0);
    parts.push(header(name, size), ...chunks);
    if (size % 2 === 1) parts.push(Buffer.from("\n"));
  };
  if (style === "gnu-long") {
    const long = members.filter((each) => each.name.length > 15);
    member("//", [Buffer.from(long.map((each) => `${each.name}/\n`).join(""), "latin1")]);
    let offset = 0;
    for (const each of members) {
      if (each.name.length > 15) {
        member(`/${offset}`, [each.data]);
        offset += each.name.length + 2;
      } else member(`${each.name}/`, [each.data]);
    }
  } else if (style === "bsd") {
    for (const each of members) {
      if (each.name.length > 15) {
        const name = Buffer.from(each.name, "latin1");
        member(`#1/${name.length}`, [name, each.data]);
      } else member(each.name, [each.data]);
    }
  } else {
    for (const each of members) member(`${each.name}/`, [each.data]);
  }
  return Buffer.concat(parts);
}

const LONG_PATH = `usr/share/icons/hicolor/128x128@2/apps/${"totum-desktop-with-a-very-long-name/".repeat(3)}icon.png`;
const PAX_PATH = `usr/share/icons/hicolor/pax/${"yet-another-long-part/".repeat(5)}icon.png`;
const LONG_MEMBER = "totum-member-with-a-very-long-name.txt";
const CONTROL_TEXT =
  "Package: totum\nVersion: 0.1.0\nArchitecture: amd64\nInstalled-Size: 1\nMaintainer: Homun\n";

const dataEntries = () => [
  { path: "usr", type: "5", mode: 0o755 },
  { path: "usr/bin", type: "5", mode: 0o755 },
  { path: `usr/bin/${APP_BINARY}`, mode: 0o755, data: Buffer.from("app") },
  ...SIDECAR_NAMES.map((name) => ({
    path: `usr/bin/${name}`,
    mode: 0o755,
    data: Buffer.from(name),
  })),
  { path: "usr/share/applications/Totum.desktop", data: Buffer.from("[Desktop Entry]\n") },
  { path: "cut", long: LONG_PATH, data: Buffer.from("png") },
  { path: "cut", pax: PAX_PATH, data: Buffer.from("png") },
  {
    path: "apps/totum-desktop.png",
    prefix: "usr/share/icons/hicolor/32x32",
    data: Buffer.from("png"),
  },
];

const PATHS = [
  "usr",
  "usr/bin",
  `usr/bin/${APP_BINARY}`,
  ...SIDECAR_NAMES.map((name) => `usr/bin/${name}`),
  "usr/share/applications/Totum.desktop",
  LONG_PATH,
  PAX_PATH,
  "usr/share/icons/hicolor/32x32/apps/totum-desktop.png",
];

function debBytes({ style = "gnu", extension = "", compress = (data) => data } = {}) {
  const members = [
    { name: "debian-binary", data: Buffer.from("2.0\n") },
    {
      name: `control.tar${extension}`,
      data: compress(tar([{ path: "./", type: "5" }, { path: "control", data: Buffer.from(CONTROL_TEXT) }])),
    },
    { name: `data.tar${extension}`, data: compress(tar(dataEntries())) },
  ];
  if (style !== "gnu") members.push({ name: LONG_MEMBER, data: Buffer.from("extra") });
  return ar(members, style);
}

const COMPRESSORS = { "": (data) => data, ".gz": zlib.gzipSync };
if (typeof zlib.zstdCompressSync === "function") COMPRESSORS[".zst"] = zlib.zstdCompressSync;

for (const style of ["gnu", "gnu-long", "bsd"]) {
  for (const [extension, compress] of Object.entries(COMPRESSORS)) {
    test(`il lettore di .deb: ar ${style}, data.tar${extension || " senza compressione"}`, (t) => {
      const root = scratch(t);
      const path = join(root, debName(VERSION));
      writeFileSync(path, debBytes({ style, extension, compress }));
      const names = readAr(readFileSync(path)).map((member) => member.name);
      assert.deepEqual(names, [
        "debian-binary",
        `control.tar${extension}`,
        `data.tar${extension}`,
        ...(style === "gnu" ? [] : [LONG_MEMBER]),
      ]);
      const { entries, control } = readDeb(path);
      assert.deepEqual(entries.map((entry) => entry.path), PATHS);
      assert.deepEqual(
        entries.map((entry) => entry.kind),
        ["dir", "dir", ...Array(PATHS.length - 2).fill("file")],
      );
      assert.deepEqual(control, {
        Package: "totum",
        Version: VERSION,
        Architecture: "amd64",
        "Installed-Size": "1",
        Maintainer: "Homun",
      });
      assert.deepEqual(checkDeb(fromArchive(entries), { version: VERSION, control }), []);
      assert.equal(entries[7].size, "totum-adapter-zcode".length);
      assert.equal(entries[2].data.toString(), "app");
      assert.equal(fromArchive(entries)[0].executable, false);
      assert.equal(fromArchive(entries)[2].executable, true);
    });
  }
}

test("un file che non è un pacchetto .deb è un errore chiaro", (t) => {
  const root = scratch(t);
  const path = join(root, "x.deb");
  assert.match(message(() => readDeb(path)), /non si legge/);
  writeFileSync(path, "non è un archivio ar");
  assert.match(message(() => readDeb(path)), /non è un archivio ar/);
  writeFileSync(path, ar([{ name: "data.tar", data: tar([]) }], "gnu"));
  assert.match(message(() => readDeb(path)), /non è un pacchetto \.deb/);
  writeFileSync(
    path,
    ar(
      [
        { name: "debian-binary", data: Buffer.from("2.0\n") },
        { name: "data.tar", data: tar([]) },
      ],
      "gnu",
    ),
  );
  assert.match(message(() => readDeb(path)), /manca control\.tar/);
  writeFileSync(
    path,
    debBytes({ extension: ".gz", compress: zlib.gzipSync }).subarray(0, 120),
  );
  assert.match(message(() => readDeb(path)), /troncat/);
});

test("le compressioni che Node non legge passano da dpkg-deb, che lo dice quando manca", (t) => {
  const root = scratch(t);
  const path = join(root, debName(VERSION));
  // Il contenuto non è davvero compresso con xz: dpkg-deb, se c'è, rifiuta.
  writeFileSync(path, debBytes({ extension: ".xz" }));
  assert.match(message(() => readDeb(path)), /dpkg-deb/);
});

test("il lettore di tar: formati, nomi lunghi e tipi", () => {
  const late = `usr/bin/${"x".repeat(120)}`;
  const buffer = tar([
    { path: "old/", ustar: false },
    { path: "old/file", ustar: false, data: Buffer.from("old") },
    { path: "usr/bin/totum", mode: 0o755, data: Buffer.from("totum"), base256: true },
    { path: "usr/hard", type: "1", link: "usr/bin/totum" },
    { path: "usr/soft", type: "2", link: "../bin/totum", mode: 0o777 },
    { path: "dev/zero", type: "3" },
    { path: "usr/bin/late", long: late, data: Buffer.from("late") },
  ]);
  const entries = readTar(buffer);
  assert.deepEqual(
    entries.map((entry) => [entry.path, entry.kind, entry.size]),
    [
      ["old", "dir", 0],
      ["old/file", "file", 3],
      ["usr/bin/totum", "file", 5],
      ["usr/hard", "hardlink", 0],
      ["usr/soft", "symlink", 0],
      ["dev/zero", "other", 0],
      [late, "file", 4],
    ],
  );
  assert.equal(entries[2].mode, 0o755);
  assert.equal(entries[3].link, "usr/bin/totum");
  assert.equal(entries[2].data.toString(), "totum");
  // Senza i due blocchi finali manca la fine dell'archivio; senza la fine
  // dei dati è troncata la voce.
  assert.match(
    message(() => readTar(buffer.subarray(0, buffer.length - 1024 - 300))),
    /fine dell'archivio/,
  );
  assert.match(
    message(() => readTar(buffer.subarray(0, buffer.length - 1024 - 512 + 2))),
    /voce troncata/,
  );
});
