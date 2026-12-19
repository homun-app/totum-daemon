// Prove della parte pura di `check-package.mjs` (DA7a): un elenco di `.deb`
// completo — col plugin di GStreamer che il bundler scrive da sé e con le
// note di rilascio (DA7c) —, uno a cui manca un sidecar e uno con un file
// estraneo; poi l'AppImage estratta, com'è la compongono il bundler,
// linuxdeploy e appimagetool, con le note di rilascio e con ciò che non ci
// deve essere; `Totum.app` e la cartella d'installazione di Windows — e in
// ciascuno le note di rilascio, dove `resource_dir()` le cerca; poi il
// lettore del `.deb` — archivio `ar` e tar — su pacchetti che la prova stessa
// scrive, nei tre stili di `ar` e con le compressioni che Node legge; poi
// l'elenco di una cartella su un albero vero e la configurazione di Tauri, da
// cui le regole nascono.

import assert from "node:assert/strict";
import {
  chmodSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import * as zlib from "node:zlib";

import { Failure } from "./lib/cli.mjs";
import { controlFields, readAr, readDeb, readTar } from "./lib/deb.mjs";
import { listDirectory, listTree } from "./lib/listing.mjs";
import {
  AGENT_PLIST,
  AGENT_PLIST_SOURCE,
  APP_BINARY,
  DEB_PLUGIN,
  NSIS_HOOKS,
  PRERM,
  PRERM_SOURCE,
  PRODUCT_NAME,
  RELEASE_NOTES,
  RELEASE_NOTES_DIRECTORY,
  STATE_DIRECTORY,
  checkAgent,
  checkAppDir,
  checkAppBundle,
  checkDeb,
  checkExecutables,
  checkInstallDir,
  checkMaintainerScripts,
  checkNsisHooks,
  checkReleaseNotes,
  checkStateRoot,
  debName,
  executables,
  fromArchive,
  maintainerScripts,
  plistVersion,
} from "./lib/package-check.mjs";
import { SIDECAR_NAMES } from "./lib/sidecars.mjs";
import { appDir, packageConfig, releaseConfig, tauriDir } from "./lib/workspace.mjs";

const VERSION = "0.1.0";

const file = (path, executable = false) => ({ path, kind: "file", executable });
const directory = (path) => ({ path, kind: "dir", executable: false });
const symlink = (path, link) => ({ path, kind: "symlink", executable: false, link });
// L'elenco senza alcune voci.
const without = (listing, ...paths) => listing.filter((entry) => !paths.includes(entry.path));
// L'elenco con una voce al posto di quella con lo stesso percorso.
const replaced = (listing, entry) => listing.map((old) => (old.path === entry.path ? entry : old));

// Dove il bundler mette le note di rilascio nel `.deb` e nell'AppImage:
// `usr/lib/<prodotto>/release-notes/`.
const NOTES = `usr/lib/${PRODUCT_NAME}/${RELEASE_NOTES_DIRECTORY}`;

// Le note di rilascio come le elenca una cartella: i file delle lingue incluse.
const notes = () => RELEASE_NOTES.map((name) => file(name));

// L'elenco di un `.deb` completo: i sei eseguibili in `usr/bin`, il file
// `.desktop`, un'icona e il plugin di GStreamer, che il bundler scrive da sé,
// e le note di rilascio.
function complete() {
  return [
    directory("usr"),
    directory("usr/bin"),
    file(`usr/bin/${APP_BINARY}`, true),
    ...SIDECAR_NAMES.map((name) => file(`usr/bin/${name}`, true)),
    directory("usr/lib"),
    directory("usr/lib/Totum"),
    directory("usr/lib/Totum/gstreamer-1.0"),
    file(DEB_PLUGIN),
    directory(NOTES),
    ...RELEASE_NOTES.map((name) => file(`${NOTES}/${name}`)),
    directory("usr/share"),
    directory("usr/share/applications"),
    file("usr/share/applications/Totum.desktop"),
    directory("usr/share/icons"),
    directory("usr/share/icons/hicolor/128x128/apps"),
    file("usr/share/icons/hicolor/128x128/apps/totum-desktop.png"),
  ];
}

// L'albero di un'AppImage estratta com'è la compongono `tauri-bundler` 2.11.1,
// linuxdeploy `07333c6` col suo plugin GTK e `appimagetool`, per Totum — che
// non accende `bundleMediaFramework` e ha per risorsa le sole note di rilascio
// (DA7c), dove il `.deb` le mette. Le librerie sono quelle della macchina che
// costruisce l'immagine: qui poche e a campione.
const ICONS = "usr/share/icons/hicolor";
// Le icone di Totum: `32x32.png`, `128x128.png` e `128x128@2x.png`, che ha
// 256 pixel, con il nome dell'eseguibile dell'applicazione.
const ICON_SIZES = ["32x32", "128x128", "256x256@2"];
const icon = (size) => `${ICONS}/${size}/apps/totum-desktop.png`;

function appImage() {
  const webkit = "usr/lib/x86_64-linux-gnu/webkit2gtk-4.1";
  return [
    symlink(".DirIcon", "Totum.png"),
    file("AppRun", true),
    file("AppRun.wrapped", true),
    file("Totum.png"),
    symlink("Totum.desktop", "usr/share/applications/Totum.desktop"),
    // Il collegamento di linuxdeploy all'icona che preferisce.
    symlink("totum-desktop.png", icon("128x128")),
    directory("apprun-hooks"),
    file("apprun-hooks/linuxdeploy-plugin-gtk.sh", true),
    directory("usr"),
    directory("usr/bin"),
    ...executables().map((name) => file(`usr/bin/${name}`, true)),
    directory("usr/lib"),
    // La cartella delle risorse, com'è nel `.deb` da cui l'AppImage nasce.
    directory(`usr/lib/${PRODUCT_NAME}`),
    directory(NOTES),
    ...RELEASE_NOTES.map((name) => file(`${NOTES}/${name}`)),
    file("usr/lib/libgtk-3.so.0.2409.4"),
    symlink("usr/lib/libgtk-3.so.0", "libgtk-3.so.0.2409.4"),
    symlink("usr/lib/imwayland.so", "gtk-3.0/3.0.0/immodules/imwayland.so"),
    directory("usr/lib/gio/modules"),
    file("usr/lib/gio/modules/giognutls.so"),
    file("usr/lib/gio/modules/giomodule.cache"),
    directory("usr/lib/x86_64-linux-gnu"),
    directory(webkit),
    directory(`${webkit}/injected-bundle`),
    file(`${webkit}/WebKitNetworkProcess`, true),
    file(`${webkit}/WebKitWebProcess`, true),
    file(`${webkit}/injected-bundle/libwebkit2gtkinjectedbundle.so`),
    directory("usr/share"),
    directory("usr/share/applications"),
    file("usr/share/applications/Totum.desktop"),
    directory("usr/share/doc"),
    directory("usr/share/doc/libgtk-3-0t64"),
    file("usr/share/doc/libgtk-3-0t64/copyright"),
    symlink("usr/share/doc/libgtk-3-0t64/libgtk-3.so.0", "copyright"),
    directory("usr/share/glib-2.0"),
    directory("usr/share/glib-2.0/schemas"),
    file("usr/share/glib-2.0/schemas/gschemas.compiled"),
    directory("usr/share/icons"),
    directory(ICONS),
    ...ICON_SIZES.flatMap((size) => [
      directory(`${ICONS}/${size}`),
      directory(`${ICONS}/${size}/apps`),
      file(icon(size)),
    ]),
    directory("usr/share/pixmaps"),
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

test("un .deb completo, col plugin di GStreamer del bundler, non ha problemi", () => {
  assert.deepEqual(checkDeb(complete(), { version: VERSION, control: CONTROL }), []);
  assert.equal(debName(VERSION), "Totum_0.1.0_amd64.deb");
  assert.deepEqual(executables(".exe").slice(0, 2), ["totum-desktop.exe", "totum-daemon.exe"]);
  assert.equal(DEB_PLUGIN, "usr/lib/Totum/gstreamer-1.0/libgsttauriasset.so");
});

test("il plugin di GStreamer nel .deb lo mette il bundler: il controllo lo ammette, non lo pretende", () => {
  // Senza il plugin — un target per cui il bundler non ne ha uno precompilato —
  // il pacchetto è come atteso: con le sue cartelle e senza il file. Le note di
  // rilascio restano: sono una risorsa di Totum, non del bundler.
  const withoutPlugin = (listing) =>
    listing.filter((entry) => !entry.path.startsWith(`usr/lib/Totum/gstreamer-1.0`));
  assert.deepEqual(checkDeb(without(complete(), DEB_PLUGIN), { version: VERSION }), []);
  assert.deepEqual(checkDeb(withoutPlugin(complete()), { version: VERSION }), []);
});

test("nel .deb il plugin è ammesso soltanto nel suo percorso, come file: usr/lib non è ammesso", () => {
  const plus = (entry) => checkDeb([...complete(), entry], { version: VERSION });
  assert.deepEqual(plus(file("usr/lib/gstreamer-1.0/libgsttauriasset.so")), [
    // Il percorso dell'AppImage, in un `.deb`, non è quello del bundler.
    "inaspettato nel pacchetto: usr/lib/gstreamer-1.0/libgsttauriasset.so (file)",
  ]);
  assert.deepEqual(
    plus(file("usr/lib/Other/gstreamer-1.0/libgsttauriasset.so")),
    ["inaspettato nel pacchetto: usr/lib/Other/gstreamer-1.0/libgsttauriasset.so (file)"],
  );
  assert.deepEqual(plus(file("usr/lib/Totum/gstreamer-1.0/libgstother.so")), [
    "inaspettato nel pacchetto: usr/lib/Totum/gstreamer-1.0/libgstother.so (file)",
  ]);
  assert.deepEqual(plus(file("usr/lib/libgsttauriasset.so")), [
    "inaspettato nel pacchetto: usr/lib/libgsttauriasset.so (file)",
  ]);
  assert.deepEqual(
    checkDeb(replaced(complete(), symlink(DEB_PLUGIN, "libgstother.so")), { version: VERSION }),
    [`inaspettato nel pacchetto: ${DEB_PLUGIN} (symlink)`],
  );
  assert.deepEqual(plus(directory("usr/lib/Totum/gstreamer-1.0/extra")), []);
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
    checkDeb([...complete(), file("usr/lib/Totum/notes.md")], { version: VERSION }),
    ["inaspettato nel pacchetto: usr/lib/Totum/notes.md (file)"],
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

test("al .deb mancano le note di rilascio, o c'è un file estraneo accanto, lo dice", () => {
  assert.equal(NOTES, "usr/lib/Totum/release-notes");
  // La cartella del prodotto: è con il nome del prodotto che il bundler la
  // scrive e che `resource_dir()` la cerca.
  const withoutEnglish = complete().filter((entry) => entry.path !== `${NOTES}/en.json`);
  assert.deepEqual(checkDeb(withoutEnglish, { version: VERSION }), [
    `manca ${NOTES}/en.json`,
  ]);
  const withoutFolder = complete().filter((entry) => !entry.path.startsWith(NOTES));
  assert.deepEqual(checkDeb(withoutFolder, { version: VERSION }), [
    `manca ${NOTES}/en.json`,
    `manca ${NOTES}/it.json`,
  ]);
  const foreign = [...complete(), file(`${NOTES}/fr.json`), directory(`${NOTES}/old`)];
  assert.deepEqual(checkDeb(foreign, { version: VERSION }), [
    `inaspettato in ${NOTES}: fr.json`,
  ]);
  // Un collegamento al posto di un file non è il file: lo dice una volta.
  const link = complete().map((entry) =>
    entry.path === `${NOTES}/en.json` ? { ...entry, kind: "symlink" } : entry,
  );
  assert.deepEqual(checkDeb(link, { version: VERSION }), [
    `inaspettato in ${NOTES}: en.json (symlink)`,
    `manca ${NOTES}/en.json`,
  ]);
  // Fuori dalla loro cartella, nella cartella del prodotto, non sono le note.
  assert.deepEqual(
    checkDeb([...complete(), file("usr/lib/Totum/en.json")], { version: VERSION }),
    ["inaspettato nel pacchetto: usr/lib/Totum/en.json (file)"],
  );
});

test("la cartella delle note di rilascio: le lingue incluse, e nient'altro", () => {
  assert.deepEqual(RELEASE_NOTES, ["en.json", "it.json"]);
  assert.deepEqual(checkReleaseNotes(notes()), []);
  assert.deepEqual(checkReleaseNotes(notes().slice(1)), ["manca release-notes/en.json"]);
  assert.deepEqual(checkReleaseNotes([]), ["manca release-notes/en.json", "manca release-notes/it.json"]);
  assert.deepEqual(checkReleaseNotes([...notes(), file("README.md")]), [
    "inaspettato in release-notes: README.md",
  ]);
  assert.deepEqual(checkReleaseNotes([...notes(), directory("old")]), [
    "inaspettato in release-notes: old (dir)",
  ]);
  assert.deepEqual(
    checkReleaseNotes([{ path: "en.json", kind: "symlink", executable: false }], { directory: "risorse" }),
    ["inaspettato in risorse: en.json (symlink)", "manca risorse/en.json", "manca risorse/it.json"],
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

test("l'AppImage estratta, com'è la fanno il bundler e linuxdeploy, non ha problemi", () => {
  assert.deepEqual(checkAppDir(appImage()), []);
  // `appimagetool` rifà `.DirIcon` verso l'icona che linuxdeploy ha collegato.
  assert.deepEqual(checkAppDir(replaced(appImage(), symlink(".DirIcon", "totum-desktop.png"))), []);
  // Con `bundleMediaFramework`: il plugin di Tauri e quelli di GStreamer del
  // sistema, gli aiutanti e l'hook del plugin di linuxdeploy.
  const gstreamer = "usr/lib/gstreamer1.0/gstreamer-1.0";
  assert.deepEqual(
    checkAppDir([
      ...appImage(),
      directory("usr/lib/gstreamer-1.0"),
      file("usr/lib/gstreamer-1.0/libgsttauriasset.so"),
      file("usr/lib/gstreamer-1.0/libgstmatroska.so"),
      directory("usr/lib/gstreamer1.0"),
      directory(gstreamer),
      file(`${gstreamer}/gst-plugin-scanner`, true),
      file("apprun-hooks/linuxdeploy-plugin-gstreamer.sh", true),
    ]),
    [],
  );
  // Dove la distribuzione tiene i processi della webview in `/usr/lib64` o in
  // `/usr/libexec`, il bundler li copia allo stesso percorso relativo.
  assert.deepEqual(
    checkAppDir([
      ...appImage(),
      directory("usr/libexec"),
      directory("usr/libexec/webkit2gtk-4.1"),
      file("usr/libexec/webkit2gtk-4.1/WebKitWebProcess", true),
      directory("usr/lib64"),
      directory("usr/lib64/webkit2gtk-4.1"),
      file("usr/lib64/webkit2gtk-4.1/WebKitWebProcess", true),
    ]),
    [],
  );
  // I metadati AppStream che `appimagetool` può scrivere, e senza il
  // collegamento all'icona, senza `AppRun.wrapped` e senza gli hook — quando
  // nessun plugin ne lascia uno: sono aggiunte, non richieste.
  assert.deepEqual(checkAppDir([...appImage(), file("usr/share/metainfo/Totum.appdata.xml")]), []);
  assert.deepEqual(
    checkAppDir(
      without(
        appImage(),
        "AppRun.wrapped",
        "apprun-hooks",
        "apprun-hooks/linuxdeploy-plugin-gtk.sh",
        "totum-desktop.png",
      ),
    ),
    [],
  );
});

test("all'AppImage estratta manca ciò che deve esserci", () => {
  assert.deepEqual(
    checkAppDir(
      without(
        appImage(),
        "AppRun",
        ".DirIcon",
        "Totum.desktop",
        "usr/share/applications/Totum.desktop",
        "usr/bin/totum",
      ),
    ),
    [
      "manca usr/bin/totum",
      "manca AppRun",
      "manca .DirIcon",
      "manca Totum.desktop",
      "manca usr/share/applications/Totum.desktop",
    ],
  );
  // L'ordine dell'elenco non cambia l'ordine dei problemi.
  assert.deepEqual(
    checkAppDir(without(appImage().reverse(), "usr/bin/totum", "AppRun")),
    ["manca usr/bin/totum", "manca AppRun"],
  );
});

test("nella radice dell'AppImage ciò che non è atteso lo dice", () => {
  assert.deepEqual(checkAppDir([...appImage(), file("leftover", true)]), [
    "inaspettato nella radice: leftover (file)",
  ]);
  assert.deepEqual(checkAppDir([...appImage(), directory("bin")]), [
    "inaspettato nella radice: bin (dir)",
  ]);
  assert.deepEqual(
    checkAppDir(replaced(appImage(), file("AppRun"))),
    ["AppRun non è eseguibile"],
  );
  assert.deepEqual(checkAppDir(replaced(appImage(), symlink("AppRun", "usr/bin/totum-desktop"))), [
    "AppRun non è un file (symlink)",
  ]);
  assert.deepEqual(checkAppDir(replaced(appImage(), file("apprun-hooks"))), [
    "apprun-hooks non è una cartella (file)",
  ]);
  assert.deepEqual(checkAppDir(replaced(appImage(), directory("Totum.png"))), [
    "Totum.png non è un file (dir)",
  ]);
});

test("i collegamenti nella radice dell'AppImage puntano dove devono", () => {
  const relink = (path, link) => replaced(appImage(), symlink(path, link));
  assert.deepEqual(checkAppDir(relink(".DirIcon", icon("128x128"))), [
    `.DirIcon punta a "${icon("128x128")}", non a un'icona della radice`,
  ]);
  // L'icona di linuxdeploy manca: quella di `.DirIcon` non c'è.
  assert.deepEqual(
    checkAppDir(without(relink(".DirIcon", "totum-desktop.png"), "totum-desktop.png")),
    ['.DirIcon punta a "totum-desktop.png", non a un\'icona della radice'],
  );
  assert.deepEqual(checkAppDir(relink("Totum.desktop", "usr/bin/totum-desktop")), [
    'Totum.desktop punta a "usr/bin/totum-desktop", non a "usr/share/applications/Totum.desktop"',
  ]);
  const other = "usr/share/icons/hicolor/128x128/apps/other.png";
  assert.deepEqual(checkAppDir(relink("totum-desktop.png", other)), [
    `totum-desktop.png punta a "${other}", non a un'icona in usr/share/icons/hicolor`,
  ]);
  // Un'icona che va bene come forma ma che non c'è.
  const missing = "usr/share/icons/hicolor/64x64/apps/totum-desktop.png";
  assert.deepEqual(checkAppDir(relink("totum-desktop.png", missing)), [
    `totum-desktop.png punta a "${missing}", che non c'è`,
  ]);
});

test("sotto usr dell'AppImage ci sono soltanto bin, lib, share, lib64 e libexec", () => {
  assert.deepEqual(checkAppDir([...appImage(), directory("usr/lib32")]), [
    "inaspettato sotto usr: usr/lib32 (dir)",
  ]);
  assert.deepEqual(checkAppDir([...appImage(), directory("usr/games")]), [
    "inaspettato sotto usr: usr/games (dir)",
  ]);
  assert.deepEqual(checkAppDir([...appImage(), file("usr/README")]), [
    "inaspettato sotto usr: usr/README (file)",
  ]);
  assert.deepEqual(
    checkAppDir([...appImage(), directory("usr/local"), directory("usr/local/bin")]),
    ["inaspettato sotto usr: usr/local (dir)"],
  );
  assert.deepEqual(
    checkAppDir([...appImage(), directory("usr/local"), file("usr/local/bin/x", true)]),
    ["inaspettato sotto usr: usr/local (dir)", "inaspettato nell'AppImage: usr/local/bin/x (file)"],
  );
});

test("in usr/bin e in usr/share/applications dell'AppImage ci sono soltanto quelli di Totum", () => {
  assert.deepEqual(
    checkAppDir([...appImage(), file("usr/bin/totum-daemon-x86_64-unknown-linux-gnu", true)]),
    ["inaspettato: usr/bin/totum-daemon-x86_64-unknown-linux-gnu"],
  );
  assert.deepEqual(
    checkAppDir(replaced(appImage(), file("usr/bin/totum"))),
    ["usr/bin/totum non è eseguibile"],
  );
  assert.deepEqual(
    checkAppDir([...appImage(), file("usr/share/applications/other.desktop")]),
    ["inaspettato in usr/share/applications: usr/share/applications/other.desktop (file)"],
  );
  assert.deepEqual(
    checkAppDir(without(appImage(), "usr/share/applications/Totum.desktop")),
    ["manca usr/share/applications/Totum.desktop"],
  );
  assert.deepEqual(
    checkAppDir(
      replaced(appImage(), symlink("usr/share/applications/Totum.desktop", "Totum.desktop")),
    ),
    ["usr/share/applications/Totum.desktop non è un file (symlink)"],
  );
});

test("in un'AppImage è inaspettato ciò che è di Totum e non sta nelle regole, non le librerie", () => {
  // `usr/lib/Totum/` c'è già: è la cartella delle risorse, con le note.
  assert.deepEqual(
    checkAppDir([
      ...appImage(),
      file("usr/lib/Totum/notes.md"),
      directory("usr/share/Totum"),
      file("usr/share/Totum/leftover"),
      directory("usr/share/doc/Totum"),
      file("usr/share/doc/Totum/changelog.gz"),
    ]),
    [
      "inaspettato nell'AppImage: usr/lib/Totum/notes.md (file)",
      "inaspettato nell'AppImage: usr/share/Totum/leftover (file)",
      "inaspettato nell'AppImage: usr/share/doc/Totum/changelog.gz (file)",
    ],
  );
  // Il plugin nel percorso del `.deb`, in un'AppImage, non è al suo posto.
  assert.deepEqual(
    checkAppDir([...appImage(), directory("usr/lib/Totum/gstreamer-1.0"), file(DEB_PLUGIN)]),
    [`inaspettato nell'AppImage: ${DEB_PLUGIN} (file)`],
  );
});

test("nell'AppImage estratta ci sono le note di rilascio, e nient'altro accanto", () => {
  // L'AppImage nasce dall'albero del `.deb`: le risorse stanno dove le mette
  // il bundler per il `.deb`, ed è lì che `resource_dir()` le cerca.
  const english = `${NOTES}/en.json`;
  const italian = `${NOTES}/it.json`;
  assert.deepEqual(checkAppDir(without(appImage(), english)), [`manca ${english}`]);
  const withoutNotes = appImage().filter((entry) => !entry.path.startsWith(NOTES));
  assert.deepEqual(checkAppDir(withoutNotes), [`manca ${english}`, `manca ${italian}`]);
  assert.deepEqual(checkAppDir([...appImage(), file(`${NOTES}/fr.json`)]), [
    `inaspettato in ${NOTES}: fr.json`,
  ]);
  // Un collegamento al posto di un file non è il file: lo dice una volta.
  const link = replaced(appImage(), symlink(english, italian));
  assert.deepEqual(checkAppDir(link), [
    `inaspettato in ${NOTES}: en.json (symlink)`,
    `manca ${english}`,
  ]);
  // Un file delle note fuori dalla loro cartella è una risorsa come le altre.
  assert.deepEqual(
    checkAppDir([...appImage(), file(`usr/lib/${PRODUCT_NAME}/en.json`)]),
    [`inaspettato nell'AppImage: usr/lib/${PRODUCT_NAME}/en.json (file)`],
  );
  // I problemi delle note stanno dopo quelli degli eseguibili e prima dello
  // scheletro della radice.
  assert.deepEqual(
    checkAppDir(without(appImage(), english, "usr/bin/totum", "AppRun")),
    ["manca usr/bin/totum", `manca ${english}`, "manca AppRun"],
  );
});

test("Totum.app ha i sei in Contents/MacOS, la versione in Info.plist, le note in Resources e l'agente in Library", () => {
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
  // L'agente di avvio del daemon (DA7e): `Contents/Library` contiene soltanto
  // `LaunchAgents/` col plist, che è quello del repository, byte per byte.
  const AGENT = readFileSync(join(tauriDir, AGENT_PLIST_SOURCE), "utf8");
  const LIBRARY = [directory("LaunchAgents"), file("LaunchAgents/com.homun.totum.daemon.plist")];
  const bundle = (overrides) => ({
    version: VERSION,
    plist: PLIST,
    notes: notes(),
    library: LIBRARY,
    agentPlist: AGENT,
    expectedAgentPlist: AGENT,
    ...overrides,
  });
  assert.equal(plistVersion(PLIST), VERSION);
  assert.equal(plistVersion("<plist version=\"1.0\"/>"), null);
  assert.deepEqual(checkAppBundle(macos, bundle({})), []);
  assert.deepEqual(checkAppBundle(macos, bundle({ version: "9.9.9" })), [
    'la versione in Info.plist è "0.1.0", non "9.9.9"',
  ]);
  assert.deepEqual(checkAppBundle(macos, bundle({ plist: "<plist/>" })), [
    "Info.plist non dice la versione (CFBundleShortVersionString)",
  ]);
  const withoutHook = macos.filter((entry) => entry.path !== "totum-claude-hook");
  assert.deepEqual(checkAppBundle(withoutHook, bundle({})), ["manca totum-claude-hook"]);
  // Le note di rilascio in `Contents/Resources/release-notes`: si cercano
  // da `resource_dir()`, che sul pacchetto è `Contents/Resources`.
  assert.deepEqual(checkAppBundle(macos, bundle({ notes: [] })), [
    "release-notes: manca release-notes/en.json",
    "release-notes: manca release-notes/it.json",
  ]);
  assert.deepEqual(
    checkAppBundle(macos, bundle({ notes: [file("en.json"), file("de.json")] })),
    ["release-notes: inaspettato in release-notes: de.json", "release-notes: manca release-notes/it.json"],
  );
  // L'agente: dopo le note e prima della versione, e tutti i problemi insieme.
  assert.deepEqual(
    checkAppBundle(
      withoutHook,
      bundle({ notes: [], library: null, agentPlist: null, version: "9.9.9" }),
    ),
    [
      "manca totum-claude-hook",
      "release-notes: manca release-notes/en.json",
      "release-notes: manca release-notes/it.json",
      `manca Contents/${AGENT_PLIST}`,
      'la versione in Info.plist è "0.1.0", non "9.9.9"',
    ],
  );
});

test("l'agente in Contents/Library: il plist del repository, e nient'altro accanto", () => {
  const AGENT = readFileSync(join(tauriDir, AGENT_PLIST_SOURCE), "utf8");
  const name = "LaunchAgents/com.homun.totum.daemon.plist";
  const LIBRARY = [directory("LaunchAgents"), file(name)];
  // Il plist del repository è quello dell'agente: l'etichetta e il programma
  // relativo al pacchetto, senza `KeepAlive`.
  assert.match(AGENT, /<key>Label<\/key>\s*<string>com\.homun\.totum\.daemon<\/string>/);
  assert.match(AGENT, /<key>BundleProgram<\/key>\s*<string>Contents\/MacOS\/totum-daemon<\/string>/);
  assert.doesNotMatch(AGENT, /KeepAlive/);
  assert.equal(AGENT_PLIST, `Library/${name}`);
  assert.deepEqual(checkAgent(LIBRARY, AGENT, AGENT), []);
  // Senza la cartella, o col file che manca.
  assert.deepEqual(checkAgent(null, null, AGENT), [`manca Contents/${AGENT_PLIST}`]);
  assert.deepEqual(checkAgent([directory("LaunchAgents")], null, AGENT), [
    `manca Contents/${AGENT_PLIST}`,
  ]);
  assert.deepEqual(checkAgent([], null, AGENT), [`manca Contents/${AGENT_PLIST}`]);
  // Un altro file o una cartella accanto, o al posto dell'agente.
  assert.deepEqual(checkAgent([...LIBRARY, file("LaunchAgents/other.plist")], AGENT, AGENT), [
    "inaspettato in Contents/Library: LaunchAgents/other.plist (file)",
  ]);
  assert.deepEqual(checkAgent([...LIBRARY, directory("Frameworks")], AGENT, AGENT), [
    "inaspettato in Contents/Library: Frameworks (dir)",
  ]);
  assert.deepEqual(
    checkAgent([directory("LaunchAgents"), symlink(name, "Info.plist")], AGENT, AGENT),
    [`manca Contents/${AGENT_PLIST}`, `inaspettato in Contents/Library: ${name} (symlink)`],
  );
  // C'è, ma non è quello del repository.
  assert.deepEqual(checkAgent(LIBRARY, `${AGENT}\n`, AGENT), [
    `Contents/${AGENT_PLIST} non è ${AGENT_PLIST_SOURCE} del repository`,
  ]);
  assert.deepEqual(checkAgent(LIBRARY, null, AGENT), [
    `Contents/${AGENT_PLIST} non è ${AGENT_PLIST_SOURCE} del repository`,
  ]);
});

test("la cartella d'installazione di Windows: i sei con .exe, uninstall.exe e le note accanto", () => {
  const installed = () => [
    ...[...executables(".exe"), "uninstall.exe"].map((name) => file(name, true)),
    directory(RELEASE_NOTES_DIRECTORY),
  ];
  // Le risorse stanno accanto all'eseguibile: è lì che `resource_dir()` le cerca.
  assert.deepEqual(checkInstallDir(installed(), notes()), []);
  assert.deepEqual(checkInstallDir([...installed(), file("leftover.dll", true)], notes()), [
    "inaspettato: leftover.dll",
  ]);
  assert.deepEqual(checkInstallDir([...installed(), directory("runtime")], notes()), [
    "inaspettato: runtime",
  ]);
  assert.deepEqual(checkInstallDir(installed().filter((entry) => entry.path !== "totum.exe"), notes()), [
    "manca totum.exe",
  ]);
  // Senza le note, o con qualcosa che non è una cartella al posto della loro.
  // Che la cartella ci sia lo dice chi la elenca: qui si controlla il contenuto.
  const withoutFolder = () => installed().filter((entry) => entry.path !== RELEASE_NOTES_DIRECTORY);
  assert.deepEqual(checkInstallDir(withoutFolder(), []), [
    "manca release-notes/en.json",
    "manca release-notes/it.json",
  ]);
  assert.deepEqual(
    checkInstallDir([...withoutFolder(), file(RELEASE_NOTES_DIRECTORY, true)], notes()),
    [`inaspettato: ${RELEASE_NOTES_DIRECTORY}`],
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

// Il `prerm` del repository (DA7f): è quello che il `.deb` della prova porta.
const PRERM_TEXT = readFileSync(join(tauriDir, PRERM_SOURCE), "utf8");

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
  // Il plugin di GStreamer, come lo scrive il bundler: senza il bit di esecuzione.
  { path: "usr/lib/Totum/gstreamer-1.0/libgsttauriasset.so", data: Buffer.from("plugin") },
  // Le note di rilascio (DA7c), con le cartelle che le contengono.
  { path: "usr/lib", type: "5", mode: 0o755 },
  { path: "usr/lib/Totum", type: "5", mode: 0o755 },
  { path: "usr/lib/Totum/release-notes", type: "5", mode: 0o755 },
  { path: "usr/lib/Totum/release-notes/en.json", data: Buffer.from("{}") },
  { path: "usr/lib/Totum/release-notes/it.json", data: Buffer.from("{}") },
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
  DEB_PLUGIN,
  "usr/lib",
  "usr/lib/Totum",
  NOTES,
  `${NOTES}/en.json`,
  `${NOTES}/it.json`,
];

// Gli script del manutentore di un `.deb` di prova: il `prerm` del repository,
// eseguibile; con `scripts` al suo posto quelli dati.
function controlScripts(scripts = [{ path: PRERM, mode: 0o755, data: Buffer.from(PRERM_TEXT) }]) {
  return scripts.map((script) => ({ ...script, data: script.data ?? Buffer.alloc(0) }));
}

function debBytes({
  style = "gnu",
  extension = "",
  compress = (data) => data,
  scripts,
} = {}) {
  const members = [
    { name: "debian-binary", data: Buffer.from("2.0\n") },
    {
      name: `control.tar${extension}`,
      data: compress(
        tar([
          { path: "./", type: "5" },
          { path: "control", data: Buffer.from(CONTROL_TEXT) },
          ...controlScripts(scripts),
        ]),
      ),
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
      const { entries, control, scripts } = readDeb(path);
      assert.deepEqual(entries.map((entry) => entry.path), PATHS);
      // Gli script del manutentore: il solo `prerm`, eseguibile, com'è nel repository.
      assert.deepEqual(
        maintainerScripts(scripts).map(({ path, kind, executable }) => [path, kind, executable]),
        [["control", "file", false], [PRERM, "file", true]],
      );
      assert.deepEqual(checkMaintainerScripts(maintainerScripts(scripts), PRERM_TEXT), []);
      // Le cartelle sono quelle dichiarate come tali nell'archivio.
      assert.deepEqual(
        entries.map((entry) => entry.kind),
        dataEntries().map((entry) => (entry.type === "5" ? "dir" : "file")),
      );
      assert.deepEqual(control, {
        Package: "totum",
        Version: VERSION,
        Architecture: "amd64",
        "Installed-Size": "1",
        Maintainer: "Homun",
      });
      assert.deepEqual(
        checkDeb(fromArchive(entries), {
          version: VERSION,
          control,
          scripts: maintainerScripts(scripts),
          prerm: PRERM_TEXT,
        }),
        [],
      );
      assert.equal(entries[7].size, "totum-adapter-zcode".length);
      assert.equal(entries[2].data.toString(), "app");
      assert.equal(fromArchive(entries)[0].executable, false);
      assert.equal(fromArchive(entries)[2].executable, true);
    });
  }
}

test("nel .deb c'è il solo prerm, eseguibile e uguale al repository; altrimenti lo dice", (t) => {
  // Le voci come le dà `readTar`, con il loro tipo.
  const good = [{ path: PRERM, kind: "file", mode: 0o755, data: Buffer.from(PRERM_TEXT) }];
  const problems = (scripts, expected = PRERM_TEXT) =>
    checkMaintainerScripts(maintainerScripts(scripts), expected);
  assert.deepEqual(problems(good), []);
  assert.deepEqual(problems([]), ["manca prerm in control.tar"]);
  assert.deepEqual(
    problems([{ path: PRERM, kind: "file", mode: 0o644, data: Buffer.from(PRERM_TEXT) }]),
    ["prerm non è eseguibile"],
  );
  assert.deepEqual(
    problems([{ path: PRERM, kind: "file", mode: 0o755, data: Buffer.from("#!/bin/sh\nexit 0\n") }]),
    ["prerm non è linux/prerm del repository"],
  );
  assert.deepEqual(problems([{ path: PRERM, kind: "dir", mode: 0o755 }]), [
    "prerm non è un file (dir)",
  ]);
  // Un altro script del manutentore è inaspettato: Totum dichiara il solo `prerm`.
  assert.deepEqual(
    problems([...good, { path: "postrm", kind: "file", mode: 0o755, data: Buffer.from("x") }]),
    ["inaspettato in control.tar: postrm (file)"],
  );
  assert.deepEqual(problems([{ path: "preinst", kind: "file", mode: 0o755, data: Buffer.from("x") }]), [
    "inaspettato in control.tar: preinst (file)",
    "manca prerm in control.tar",
  ]);
  // In un `.deb` intero lo legge il lettore, e lo nomina il controllo del pacchetto.
  const root = scratch(t);
  const path = join(root, debName(VERSION));
  writeFileSync(
    path,
    debBytes({ scripts: [{ path: PRERM, mode: 0o644, data: Buffer.from(PRERM_TEXT) }] }),
  );
  const { entries, control, scripts } = readDeb(path);
  assert.deepEqual(
    checkDeb(fromArchive(entries), {
      version: VERSION,
      control,
      scripts: maintainerScripts(scripts),
      prerm: PRERM_TEXT,
    }),
    ["prerm non è eseguibile"],
  );
  // Senza gli script il controllo del `.deb` non li nomina.
  assert.deepEqual(checkDeb(fromArchive(entries), { version: VERSION, control }), []);
  // Il testo del repository è uno script POSIX sh: l'interprete, la notice e la
  // forma da riga di comando ci sono.
  assert.ok(PRERM_TEXT.startsWith("#!/bin/sh\n"));
  assert.ok(
    PRERM_TEXT.includes(
      "Totum keeps this account's data (phones, identity, hooks in Claude Code). Use Totum › Settings › Uninstall Totum before removing the package.",
    ),
  );
  assert.ok(PRERM_TEXT.includes("timeout 120 runuser"));
  assert.ok(PRERM_TEXT.includes('"$app" --uninstall'));
});

test("gli hook NSIS: soltanto la macro di Totum, e dentro soltanto i nomi del modello", () => {
  const hooks = readFileSync(join(tauriDir, NSIS_HOOKS), "utf8");
  assert.deepEqual(checkNsisHooks(hooks), []);
  // Ciò che il modello garantisce quando inserisce la macro (DA7f): chiude
  // l'istanza col suo stesso controllo e chiama la forma da riga di comando
  // dell'eseguibile dell'applicazione, mai in un aggiornamento.
  assert.ok(hooks.includes("${If} $UpdateMode <> 1"));
  assert.ok(hooks.includes('!insertmacro CheckIfAppIsRunning "$INSTDIR\\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"'));
  assert.ok(hooks.includes('ExecWait \'"$INSTDIR\\${MAINBINARYNAME}.exe" --uninstall\''));
  assert.deepEqual(
    checkNsisHooks("!macro NSIS_HOOK_PREUNINSTALL\n  ${If} $UpdateMode <> 1\n    DetailPrint \"x\"\n  ${EndIf}\n!macroend\n"),
    [],
  );
  assert.deepEqual(checkNsisHooks(""), ["manca la macro NSIS_HOOK_PREUNINSTALL"]);
  assert.deepEqual(
    checkNsisHooks("!define X 1\n!macro NSIS_HOOK_PREUNINSTALL\n!macroend\n"),
    ["fuori da una macro: !define X 1"],
  );
  assert.deepEqual(
    checkNsisHooks("!macro NSIS_HOOK_PREUNINSTALL\n!macroend\n!macro NSIS_HOOK_POSTINSTALL\n!macroend\n"),
    ["macro non prevista: NSIS_HOOK_POSTINSTALL"],
  );
  assert.deepEqual(
    checkNsisHooks("!macro NSIS_HOOK_PREUNINSTALL\n  ${If} $UpdateMode <> 1\n"),
    ["una macro non è chiusa"],
  );
  assert.deepEqual(
    checkNsisHooks("!macro NSIS_HOOK_PREUNINSTALL\n  ${If} ${UPDATEMODE} = 1\n  ${EndIf}\n!macroend\n"),
    ["nome fuori dalla macro: ${UPDATEMODE}"],
  );
  // Commenti e righe vuote ovunque; un commento dopo una riga di codice resta codice.
  assert.deepEqual(
    checkNsisHooks("; commento\n\n!macro NSIS_HOOK_PREUNINSTALL ; x\n  ; dentro\n  DetailPrint \"a ; b\"\n!macroend\n"),
    [],
  );
});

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

// Da qui: l'elenco di una cartella su un albero vero e la configurazione di
// Tauri.

test(
  "l'elenco di una cartella scende nelle cartelle, non nei collegamenti, e legge le destinazioni",
  { skip: process.platform === "win32" && "su Windows i collegamenti chiedono privilegi" },
  (t) => {
    const root = scratch(t);
    const write = (path, mode) => {
      writeFileSync(join(root, path), path);
      chmodSync(join(root, path), mode);
    };
    mkdirSync(join(root, "usr/bin"), { recursive: true });
    mkdirSync(join(root, "usr/lib"));
    mkdirSync(join(root, "usr/share/pixmaps"), { recursive: true });
    write("AppRun", 0o755);
    write("Totum.png", 0o644);
    symlinkSync("Totum.png", join(root, ".DirIcon"));
    write("usr/bin/totum", 0o755);
    write("usr/bin/helper", 0o644);
    symlinkSync("totum", join(root, "usr/bin/current"));
    write("usr/lib/liba.so.1.0", 0o644);
    symlinkSync("liba.so.1.0", join(root, "usr/lib/liba.so.1"));
    symlinkSync("../bin", join(root, "usr/lib/binlink"));
    assert.deepEqual(listTree(root), [
      symlink(".DirIcon", "Totum.png"),
      file("AppRun", true),
      file("Totum.png"),
      directory("usr"),
      directory("usr/bin"),
      symlink("usr/bin/current", "totum"),
      file("usr/bin/helper"),
      file("usr/bin/totum", true),
      directory("usr/lib"),
      // Un collegamento a una cartella è una voce: non si scende.
      symlink("usr/lib/binlink", "../bin"),
      symlink("usr/lib/liba.so.1", "liba.so.1.0"),
      file("usr/lib/liba.so.1.0"),
      directory("usr/share"),
      directory("usr/share/pixmaps"),
    ]);
    // Senza discendere e con i soli nomi, per `Contents/MacOS` e la cartella
    // di Windows.
    assert.deepEqual(listDirectory(join(root, "usr/bin")), [
      symlink("current", "totum"),
      file("helper"),
      file("totum", true),
    ]);
    assert.match(message(() => listTree(join(root, "missing"))), /la cartella non si legge/);
  },
);

test("la configurazione di Tauri è quella da cui nascono le regole", () => {
  const read = (file) => JSON.parse(readFileSync(file, "utf8"));
  const base = read(join(tauriDir, "tauri.conf.json"));
  const overlay = read(join(appDir, packageConfig));
  assert.equal(base.productName, PRODUCT_NAME);
  // L'unica risorsa è la cartella delle note di rilascio (DA7c), nella forma a
  // mappa che la mette in `release-notes/` della cartella delle risorse: il
  // controllo dei pacchetti le pretende lì. Né altre risorse né changelog: il
  // bundler scrive nel pacchetto soltanto gli eseguibili, il file `.desktop`,
  // le icone, il plugin e le note, e `check-package.mjs` rifiuta il resto. Chi
  // ne aggiunge uno aggiunge là la regola, e la prova sta qui a dirlo.
  assert.deepEqual(base.bundle.resources, {
    [`resources/${RELEASE_NOTES_DIRECTORY}`]: RELEASE_NOTES_DIRECTORY,
  });
  // L'overlay non la copre: nel pacchetto valgono le risorse della base.
  assert.equal(overlay.bundle.resources, undefined);
  // L'unico file personalizzato è il plist dell'agente di avvio del daemon
  // (DA7e), nell'overlay — vale soltanto per `tauri build` —, con la chiave
  // relativa a `Contents` e il valore relativo a `src-tauri`: è così che il
  // bundler lo copia (`copy_custom_files_to_bundle`), e `check-package.mjs`
  // lo pretende in `Contents/Library/LaunchAgents/`, uguale al repository.
  // Chi ne aggiunge un altro aggiunge là la regola.
  assert.deepEqual(overlay.bundle.macOS.files, { [AGENT_PLIST]: AGENT_PLIST_SOURCE });
  const agent = readFileSync(join(tauriDir, AGENT_PLIST_SOURCE), "utf8");
  assert.equal(agent.includes("<string>com.homun.totum.daemon</string>"), true);
  // L'overlay del rilascio (DA7b) accende soltanto gli artefatti dell'updater.
  const release = read(join(appDir, releaseConfig));
  assert.deepEqual(release, { bundle: { createUpdaterArtifacts: true } });
  // Gli hook NSIS (DA7f) e lo `prerm` del `.deb` (DA7f) stanno nell'overlay,
  // con la sorgente relativa a `src-tauri` come il plist dell'agente: la CLI
  // porta lì la cartella di lavoro prima di leggerlo. Sono tutto ciò che
  // l'overlay dice di Windows e del `.deb`, e la configurazione di base e
  // quella del rilascio non ne dicono nulla.
  assert.deepEqual(overlay.bundle.windows, { nsis: { installerHooks: NSIS_HOOKS } });
  assert.deepEqual(overlay.bundle.linux, { deb: { preRemoveScript: PRERM_SOURCE } });
  for (const { bundle } of [base, release]) {
    assert.equal(bundle.windows?.nsis?.installerHooks, undefined);
    assert.equal(bundle.linux?.deb?.preRemoveScript, undefined);
  }
  for (const { bundle } of [base, overlay, release]) {
    assert.equal(bundle.resourcesMap, undefined);
    assert.equal(bundle.linux?.deb?.files, undefined);
    assert.equal(bundle.linux?.deb?.changelog, undefined);
    assert.equal(bundle.linux?.appimage?.files, undefined);
  }
  // L'installer NSIS mette il programma in `%LOCALAPPDATA%\<productName>` e
  // il suo disinstallatore toglie, con «Delete app data», `%APPDATA%\<identifier>`
  // e `%LOCALAPPDATA%\<identifier>`. La radice di stato del daemon su Windows è
  // `%LOCALAPPDATA%\TotumDaemon` (AD-067), una cartella sorella dell'una e
  // dell'altra: nessuno dei due nomi può essere lei. Nessuna configurazione
  // dice `installMode`, che resta `currentUser`, quello per cui quel percorso
  // d'installazione è vero.
  assert.deepEqual(checkStateRoot(base.productName, base.identifier), []);
  assert.equal(base.identifier, "com.homun.totum");
  for (const config of [base, overlay, release]) {
    assert.equal(config.bundle.windows?.nsis?.installMode, undefined);
  }
  assert.deepEqual(checkStateRoot(STATE_DIRECTORY, base.identifier), [
    `productName è ${STATE_DIRECTORY}: l'installer metterebbe il programma nella radice di stato del daemon`,
  ]);
  assert.deepEqual(checkStateRoot(base.productName, STATE_DIRECTORY.toUpperCase()), [
    `identifier è ${STATE_DIRECTORY}: «Delete app data» cancellerebbe la radice di stato del daemon`,
  ]);
});
